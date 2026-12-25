use object::read::elf::{Dyn, ElfFile, FileHeader, Sym};
use object::read::macho::{LoadCommandVariant, MachHeader, MachOFile, Nlist};
use object::read::pe::{ImageNtHeaders, Import as PeImport, PeFile};
use object::{BinaryFormat, FileKind, LittleEndian, Object, ObjectSegment, elf, macho};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ImportedSymbol {
    Name(String),
    Ordinal(u16),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Import {
    pub(super) library: Option<String>,
    pub(super) symbol: ImportedSymbol,
}

#[derive(Debug)]
pub(super) struct CompiledLibrary {
    pub(super) format: BinaryFormat,
    pub(super) imports: Vec<Import>,
    pub(super) exports: BTreeSet<String>,
    pub(super) dependencies: BTreeSet<String>,
    pub(super) search_paths: Vec<String>,
    pub(super) loaded_data: Vec<Vec<u8>>,
}

type Read<T> = Result<T, String>;

fn text(bytes: &[u8]) -> Read<String> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| error.to_string())
}

fn invalid(error: object::Error) -> String {
    error.to_string()
}

fn loaded_data<'data>(file: &impl Object<'data>) -> Read<Vec<Vec<u8>>> {
    file.segments()
        .map(|segment| segment.data().map(<[u8]>::to_vec).map_err(invalid))
        .collect()
}

impl CompiledLibrary {
    pub(super) fn parse(data: &[u8]) -> Read<Self> {
        match FileKind::parse(data).map_err(invalid)? {
            FileKind::Pe32 => Self::pe(
                &PeFile::<object::pe::ImageNtHeaders32>::parse(data).map_err(invalid)?,
                data,
            ),
            FileKind::Pe64 => Self::pe(
                &PeFile::<object::pe::ImageNtHeaders64>::parse(data).map_err(invalid)?,
                data,
            ),
            FileKind::Elf32 => Self::elf(
                &ElfFile::<elf::FileHeader32<object::Endianness>>::parse(data).map_err(invalid)?,
                data,
            ),
            FileKind::Elf64 => Self::elf(
                &ElfFile::<elf::FileHeader64<object::Endianness>>::parse(data).map_err(invalid)?,
                data,
            ),
            FileKind::MachO32 => Self::mach_o(
                &MachOFile::<macho::MachHeader32<object::Endianness>>::parse(data)
                    .map_err(invalid)?,
            ),
            FileKind::MachO64 => Self::mach_o(
                &MachOFile::<macho::MachHeader64<object::Endianness>>::parse(data)
                    .map_err(invalid)?,
            ),
            kind => Err(format!("unsupported library format {kind:?}")),
        }
    }

    fn pe<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>, data: &[u8]) -> Read<Self> {
        let mut imports = Vec::new();
        let mut dependencies = BTreeSet::new();
        let mut record = |library: &[u8], symbol: PeImport<'_>| -> Read<()> {
            imports.push(Import {
                library: Some(text(library)?),
                symbol: match symbol {
                    PeImport::Name(_, name) => ImportedSymbol::Name(text(name)?),
                    PeImport::Ordinal(ordinal) => ImportedSymbol::Ordinal(ordinal),
                },
            });
            Ok(())
        };
        let table = file
            .import_table()
            .map_err(invalid)?
            .ok_or("the library has no import table")?;
        let mut descriptors = table.descriptors().map_err(invalid)?;
        while let Some(descriptor) = descriptors.next().map_err(invalid)? {
            let library = table
                .name(descriptor.name.get(LittleEndian))
                .map_err(invalid)?;
            dependencies.insert(text(library)?);
            let named = descriptor.original_first_thunk.get(LittleEndian);
            let address = if named == 0 {
                descriptor.first_thunk.get(LittleEndian)
            } else {
                named
            };
            let mut thunks = table.thunks(address).map_err(invalid)?;
            while let Some(thunk) = thunks.next::<Pe>().map_err(invalid)? {
                record(library, table.import::<Pe>(thunk).map_err(invalid)?)?;
            }
        }
        if let Some(table) = file
            .data_directories()
            .delay_load_import_table(data, &file.section_table())
            .map_err(invalid)?
        {
            let mut descriptors = table.descriptors().map_err(invalid)?;
            while let Some(descriptor) = descriptors.next().map_err(invalid)? {
                let library = table
                    .name(descriptor.dll_name_rva.get(LittleEndian))
                    .map_err(invalid)?;
                dependencies.insert(text(library)?);
                let mut thunks = table
                    .thunks(descriptor.import_name_table_rva.get(LittleEndian))
                    .map_err(invalid)?;
                while let Some(thunk) = thunks.next::<Pe>().map_err(invalid)? {
                    record(library, table.import::<Pe>(thunk).map_err(invalid)?)?;
                }
            }
        }
        let mut exports = BTreeSet::new();
        if let Some(table) = file.export_table().map_err(invalid)? {
            for (pointer, _) in table.name_iter() {
                exports.insert(text(table.name_from_pointer(pointer).map_err(invalid)?)?);
            }
        }
        Ok(Self {
            format: BinaryFormat::Pe,
            imports,
            exports,
            dependencies,
            search_paths: Vec::new(),
            loaded_data: loaded_data(file)?,
        })
    }

    fn elf<Elf: FileHeader>(file: &ElfFile<'_, Elf>, data: &[u8]) -> Read<Self> {
        let endian = file.endian();
        let sections = file.elf_section_table();
        let (entries, strings) = sections
            .dynamic(endian, data)
            .map_err(invalid)?
            .ok_or("the library has no dynamic section")?;
        let strings = sections.strings(endian, data, strings).map_err(invalid)?;
        let mut dependencies = BTreeSet::new();
        let mut search_paths = Vec::new();
        for entry in entries {
            let tag = entry
                .tag32(endian)
                .ok_or("the library has an invalid dynamic entry")?;
            if tag == elf::DT_NULL {
                break;
            }
            let value = || {
                entry
                    .string(endian, strings)
                    .map_err(invalid)
                    .and_then(text)
            };
            match tag {
                elf::DT_NEEDED | elf::DT_AUXILIARY | elf::DT_FILTER => {
                    dependencies.insert(value()?);
                }
                elf::DT_RPATH | elf::DT_RUNPATH => {
                    search_paths.extend(value()?.split(':').map(str::to_owned));
                }
                _ => {}
            }
        }
        let symbols = file.elf_dynamic_symbol_table();
        if symbols.is_empty() {
            return Err("the library has no dynamic symbols".into());
        }
        let mut imports = Vec::new();
        let mut exports = BTreeSet::new();
        for symbol in symbols.iter() {
            let name = text(symbol.name(endian, symbols.strings()).map_err(invalid)?)?;
            if name.is_empty() || symbol.st_bind() == elf::STB_LOCAL {
                continue;
            }
            if symbol.is_definition(endian) {
                exports.insert(name);
            } else {
                imports.push(Import {
                    library: None,
                    symbol: ImportedSymbol::Name(name),
                });
            }
        }
        Ok(Self {
            format: BinaryFormat::Elf,
            imports,
            exports,
            dependencies,
            search_paths,
            loaded_data: loaded_data(file)?,
        })
    }

    fn mach_o<Mach: MachHeader>(file: &MachOFile<'_, Mach>) -> Read<Self> {
        let endian = file.endian();
        if file.macho_header().flags(endian) & macho::MH_TWOLEVEL == 0 {
            return Err("the library uses a flat symbol namespace".into());
        }
        let mut dependencies = BTreeSet::new();
        let mut search_paths = Vec::new();
        let mut commands = file.macho_load_commands().map_err(invalid)?;
        while let Some(command) = commands.next().map_err(invalid)? {
            if let Some(dylib) = command.dylib().map_err(invalid)? {
                dependencies.insert(text(
                    command.string(endian, dylib.dylib.name).map_err(invalid)?,
                )?);
            }
            if let LoadCommandVariant::Rpath(rpath) = command.variant().map_err(invalid)? {
                search_paths.push(text(command.string(endian, rpath.path).map_err(invalid)?)?);
            }
        }
        let symbols = file.macho_symbol_table();
        if symbols.is_empty() {
            return Err("the library has no symbol table".into());
        }
        let mut imports = Vec::new();
        let mut exports = BTreeSet::new();
        for symbol in symbols.iter() {
            if symbol.is_stab() || symbol.n_type() & macho::N_EXT == 0 {
                continue;
            }
            let name = text(symbol.name(endian, symbols.strings()).map_err(invalid)?)?;
            let name = name.strip_prefix('_').unwrap_or(&name).to_owned();
            if symbol.is_undefined() {
                imports.push(Import {
                    library: None,
                    symbol: ImportedSymbol::Name(name),
                });
            } else {
                exports.insert(name);
            }
        }
        Ok(Self {
            format: BinaryFormat::MachO,
            imports,
            exports,
            dependencies,
            search_paths,
            loaded_data: loaded_data(file)?,
        })
    }
}

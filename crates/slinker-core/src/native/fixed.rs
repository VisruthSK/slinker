use super::library::{Read, invalid, text};
use crate::package::{FixedObject, SymbolName};
use object::macho::DyldInfoCommand;
use object::read::elf::{ElfFile, FileHeader, SectionHeader, Sym};
use object::read::macho::{Fixup, LoadCommandVariant, MachHeader, MachOFile, Segment};
use object::read::pe::{ImageNtHeaders, Import as PeImport, ImportThunkList, PeFile};
use object::{
    Architecture, Endian, FileKind, LittleEndian, Object, ObjectSection, RelocationFlags,
    RelocationTarget, SectionFlags, elf, macho, pe,
};
use std::collections::BTreeMap;

const POINTER: u64 = 8;

#[derive(Clone, Debug)]
enum Pointer {
    Inside(u64),
    Imported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Code,
    ReadOnly,
    Writable,
}

struct Area<'data> {
    address: u64,
    data: &'data [u8],
    access: Access,
}

struct Image<'data> {
    architecture: Architecture,
    areas: Vec<Area<'data>>,
    pointers: BTreeMap<u64, Pointer>,
}

pub(super) fn fixed_results(data: &[u8]) -> Read<BTreeMap<SymbolName, FixedObject>> {
    let image = match FileKind::parse(data).map_err(invalid)? {
        FileKind::Pe64 => {
            Image::pe(&PeFile::<object::pe::ImageNtHeaders64>::parse(data).map_err(invalid)?)?
        }
        FileKind::Elf64 => Image::elf(
            &ElfFile::<elf::FileHeader64<object::Endianness>>::parse(data).map_err(invalid)?,
        )?,
        FileKind::MachO64 => Image::mach_o(
            &MachOFile::<object::macho::MachHeader64<object::Endianness>>::parse(data)
                .map_err(invalid)?,
            data,
        )?,
        _ => return Ok(BTreeMap::new()),
    };
    Ok(image.fixed_results())
}

impl<'data> Image<'data> {
    fn pe<Pe: ImageNtHeaders>(file: &PeFile<'data, Pe>) -> Read<Self> {
        let base = file.relative_address_base();
        let mut areas = Vec::new();
        for section in file.sections() {
            let SectionFlags::Coff { characteristics } = section.flags() else {
                continue;
            };
            areas.push(Area {
                address: section.address(),
                data: section.data().map_err(invalid)?,
                access: if characteristics & pe::IMAGE_SCN_MEM_WRITE != Default::default() {
                    Access::Writable
                } else if characteristics & pe::IMAGE_SCN_MEM_EXECUTE != Default::default() {
                    Access::Code
                } else {
                    Access::ReadOnly
                },
            });
        }
        let mut image = Self {
            architecture: file.architecture(),
            areas,
            pointers: BTreeMap::new(),
        };
        if let Some(mut blocks) = file
            .data_directories()
            .relocation_blocks(file.data(), &file.section_table())
            .map_err(invalid)?
        {
            while let Some(block) = blocks.next().map_err(invalid)? {
                for relocation in block {
                    if relocation.typ == pe::IMAGE_REL_BASED_DIR64 {
                        let slot = base + u64::from(relocation.virtual_address);
                        image.point_in_place(slot);
                    }
                }
            }
        }
        let Some(table) = file.import_table().map_err(invalid)? else {
            return Ok(image);
        };
        let mut descriptors = table.descriptors().map_err(invalid)?;
        while let Some(descriptor) = descriptors.next().map_err(invalid)? {
            let library = table
                .name(descriptor.name.get(LittleEndian))
                .map_err(invalid)?;
            if !library.eq_ignore_ascii_case(b"R.dll") {
                continue;
            }
            let first = descriptor.first_thunk.get(LittleEndian);
            let named = match descriptor.original_first_thunk.get(LittleEndian) {
                0 => first,
                named => named,
            };
            let mut thunks: ImportThunkList<'_> = table.thunks(named).map_err(invalid)?;
            let mut slot = base + u64::from(first);
            while let Some(thunk) = thunks.next::<Pe>().map_err(invalid)? {
                if let PeImport::Name(_, name) = table.import::<Pe>(thunk).map_err(invalid)? {
                    image.pointers.insert(slot, Pointer::Imported(text(name)?));
                }
                slot += POINTER;
            }
        }
        Ok(image)
    }

    fn elf<Elf: FileHeader>(file: &ElfFile<'data, Elf>) -> Read<Self> {
        let endian = file.endian();
        let sealed = file
            .elf_program_headers()
            .iter()
            .filter(|header| {
                object::read::elf::ProgramHeader::p_type(*header, endian) == elf::PT_GNU_RELRO
            })
            .map(|header| {
                let start: u64 = object::read::elf::ProgramHeader::p_vaddr(header, endian).into();
                let size: u64 = object::read::elf::ProgramHeader::p_memsz(header, endian).into();
                start..start + size
            })
            .collect::<Vec<_>>();
        let mut areas = Vec::new();
        for section in file.sections() {
            let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
                continue;
            };
            if sh_flags & elf::SHF_ALLOC == Default::default() {
                continue;
            }
            let is_sealed = sealed
                .iter()
                .any(|range| range.contains(&section.address()));
            areas.push(Area {
                address: section.address(),
                data: section.data().map_err(invalid)?,
                access: if sh_flags & elf::SHF_EXECINSTR != Default::default() {
                    Access::Code
                } else if sh_flags & elf::SHF_WRITE == Default::default() || is_sealed {
                    Access::ReadOnly
                } else {
                    Access::Writable
                },
            });
        }
        let mut image = Self {
            architecture: file.architecture(),
            areas,
            pointers: BTreeMap::new(),
        };
        for section in file.elf_section_table().iter() {
            if let Some(slots) = section.relr(endian, file.data()).map_err(invalid)? {
                for slot in slots {
                    image.point_in_place(slot.into());
                }
            }
        }
        let symbols = file.elf_dynamic_symbol_table();
        for (slot, relocation) in file.dynamic_relocations().into_iter().flatten() {
            let RelocationFlags::Elf { r_type } = relocation.flags() else {
                continue;
            };
            let addend = relocation.addend().cast_unsigned();
            let pointer = match (image.architecture, r_type, relocation.target()) {
                (Architecture::X86_64, elf::R_X86_64_RELATIVE, _)
                | (Architecture::Aarch64, elf::R_AARCH64_RELATIVE, _) => Pointer::Inside(addend),
                (
                    Architecture::X86_64,
                    elf::R_X86_64_64 | elf::R_X86_64_GLOB_DAT,
                    RelocationTarget::Symbol(index),
                )
                | (
                    Architecture::Aarch64,
                    elf::R_AARCH64_ABS64 | elf::R_AARCH64_GLOB_DAT,
                    RelocationTarget::Symbol(index),
                ) => {
                    let symbol = symbols.symbol(index).map_err(invalid)?;
                    if symbol.is_definition(endian, symbols.strings()) {
                        let address: u64 = symbol.st_value(endian).into();
                        Pointer::Inside(address.wrapping_add(addend))
                    } else if addend == 0 {
                        Pointer::Imported(text(
                            symbol.name(endian, symbols.strings()).map_err(invalid)?,
                        )?)
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            image.pointers.insert(slot, pointer);
        }
        Ok(image)
    }

    fn mach_o<Mach: MachHeader>(file: &MachOFile<'data, Mach>, data: &'data [u8]) -> Read<Self> {
        let endian = file.endian();
        let mut areas = Vec::new();
        let mut segments = Vec::new();
        let mut fixups = None;
        let mut opcodes = None;
        let mut commands = file.macho_load_commands().map_err(invalid)?;
        while let Some(command) = commands.next().map_err(invalid)? {
            if let LoadCommandVariant::Segment64(segment, _) = command.variant().map_err(invalid)? {
                let bytes = segment
                    .data(endian, data)
                    .map_err(|()| "a segment lies outside the library".to_owned())?;
                let address: u64 = segment.vmaddr(endian);
                segments.push((address, bytes));
                areas.push(Area {
                    address,
                    data: bytes,
                    access: match segment.name() {
                        b"__TEXT" => Access::Code,
                        b"__DATA_CONST" => Access::ReadOnly,
                        _ => Access::Writable,
                    },
                });
            }
            if let Some(command) = command.dyld_info().map_err(invalid)? {
                opcodes = Some(command);
            }
            if let Some(command) = command.dyld_chained_fixups().map_err(invalid)? {
                fixups = Some(command.chained_fixups(endian, data).map_err(invalid)?);
            }
        }
        let mut image = Self {
            architecture: file.architecture(),
            areas,
            pointers: BTreeMap::new(),
        };
        if let Some(opcodes) = opcodes {
            image.follow_opcodes(opcodes, endian, data, &segments)?;
        }
        let Some(fixups) = fixups else {
            return Ok(image);
        };
        let imports = fixups
            .imports(endian)
            .map_err(invalid)?
            .map(|import| {
                let import = import.map_err(invalid)?;
                let name = text(import.name)?;
                Ok((
                    name.strip_prefix('_').unwrap_or(&name).to_owned(),
                    import.addend,
                ))
            })
            .collect::<Read<Vec<_>>>()?;
        let base = file.relative_address_base();
        let mut chains = fixups.segments(endian).map_err(invalid)?;
        while let Some(chain) = chains.next().map_err(invalid)? {
            let Some((address, bytes)) = segments.get(chain.index() as usize) else {
                return Err("a fixup names an unknown segment".into());
            };
            let mut slots = chain.fixups(endian, base, bytes);
            while let Some((offset, fixup)) = slots.next().map_err(invalid)? {
                let pointer = match fixup {
                    Fixup::Rebase(rebase) => {
                        Pointer::Inside(base.wrapping_add(rebase.target_offset))
                    }
                    Fixup::Bind(bind) => match imports.get(bind.ordinal as usize) {
                        Some((name, 0)) if bind.addend == 0 => Pointer::Imported(name.clone()),
                        _ => continue,
                    },
                    _ => continue,
                };
                image.pointers.insert(address + offset, pointer);
            }
        }
        Ok(image)
    }

    fn follow_opcodes<E: Endian>(
        &mut self,
        opcodes: &DyldInfoCommand<E>,
        endian: E,
        data: &'data [u8],
        segments: &[(u64, &'data [u8])],
    ) -> Read<()> {
        let slot = |segment: u8, offset: u64| {
            segments
                .get(usize::from(segment))
                .and_then(|(address, _)| address.checked_add(offset))
                .ok_or_else(|| "a fixup names an unknown segment".to_owned())
        };
        let mut rebases = opcodes
            .rebases(endian, data, POINTER as u8)
            .map_err(invalid)?;
        while let Some(rebase) = rebases.next().map_err(invalid)? {
            if rebase.kind == macho::REBASE_TYPE_POINTER {
                self.point_in_place(slot(rebase.segment_index, rebase.segment_offset)?);
            }
        }
        let mut binds = opcodes
            .binds(endian, data, POINTER as u8)
            .map_err(invalid)?;
        while let Some(bind) = binds.next().map_err(invalid)? {
            if bind.kind == macho::BIND_TYPE_POINTER && bind.addend == 0 {
                let name = text(bind.symbol)?;
                let name = name.strip_prefix('_').unwrap_or(&name).to_owned();
                self.pointers.insert(
                    slot(bind.segment_index, bind.segment_offset)?,
                    Pointer::Imported(name),
                );
            }
        }
        let mut replaced = opcodes
            .weak_binds(endian, data, POINTER as u8)
            .map_err(invalid)?;
        while let Some(bind) = replaced.next().map_err(invalid)? {
            self.pointers
                .remove(&slot(bind.segment_index, bind.segment_offset)?);
        }
        Ok(())
    }

    fn point_in_place(&mut self, slot: u64) {
        if let Some(bytes) = self.bytes(slot).and_then(|(_, bytes)| bytes.first_chunk()) {
            self.pointers
                .insert(slot, Pointer::Inside(u64::from_le_bytes(*bytes)));
        }
    }

    fn bytes(&self, address: u64) -> Option<(Access, &'data [u8])> {
        self.areas.iter().find_map(|area| {
            let start = usize::try_from(address.checked_sub(area.address)?).ok()?;
            let bytes = area.data.get(start..)?;
            (!bytes.is_empty()).then_some((area.access, bytes))
        })
    }

    fn name_at(&self, address: u64) -> Option<SymbolName> {
        let (_, bytes) = self.bytes(address)?;
        let end = bytes.iter().position(|byte| *byte == 0)?;
        let name = std::str::from_utf8(&bytes[..end]).ok()?;
        (!name.is_empty() && name.chars().all(|character| character.is_ascii_graphic()))
            .then(|| name.into())
    }

    fn fixed_results(&self) -> BTreeMap<SymbolName, FixedObject> {
        let mut results = BTreeMap::<SymbolName, Option<FixedObject>>::new();
        for (slot, pointer) in &self.pointers {
            let (Pointer::Inside(name), Some(Pointer::Inside(function))) =
                (pointer, self.pointers.get(&(slot + POINTER)))
            else {
                continue;
            };
            let Some((Access::Code, code)) = self.bytes(*function) else {
                continue;
            };
            let Some(name) = self.name_at(*name) else {
                continue;
            };
            let object = match self.bytes(*slot) {
                Some((Access::ReadOnly, _)) => self.returned_by(*function, code),
                _ => None,
            };
            results
                .entry(name)
                .and_modify(|known| {
                    if *known != object {
                        *known = None;
                    }
                })
                .or_insert(object);
        }
        results
            .into_iter()
            .filter_map(|(name, object)| Some((name, object?)))
            .collect()
    }

    fn returned_by(&self, address: u64, code: &[u8]) -> Option<FixedObject> {
        let symbol = match self.architecture {
            Architecture::X86_64 => self.returned_on_x86_64(address, code),
            Architecture::Aarch64 => self.returned_on_aarch64(address, code),
            _ => None,
        }?;
        match symbol {
            "R_MissingArg" => Some(FixedObject::MissingArgument),
            "R_NilValue" => Some(FixedObject::Null),
            _ => None,
        }
    }

    fn imported_through(&self, slot: u64) -> Option<&str> {
        match self.pointers.get(&slot)? {
            Pointer::Imported(symbol) => Some(symbol),
            Pointer::Inside(_) => None,
        }
    }

    fn returned_on_x86_64(&self, address: u64, code: &[u8]) -> Option<&str> {
        const KEEPS_THE_RESULT: [&[u8]; 4] = [
            &[0xf3, 0x0f, 0x1e, 0xfa],
            &[0x55],
            &[0x48, 0x89, 0xe5],
            &[0x5d],
        ];
        let mut held = Held::Nothing;
        let mut at = 0;
        loop {
            let rest = code.get(at..)?;
            if let Some(skipped) = KEEPS_THE_RESULT
                .iter()
                .find(|instruction| rest.starts_with(instruction))
            {
                at += skipped.len();
            } else if let [0x48, 0x8b, 0x05, a, b, c, d, ..] = rest {
                at += 7;
                let slot = address
                    .checked_add(at as u64)?
                    .checked_add_signed(i32::from_le_bytes([*a, *b, *c, *d]).into())?;
                held = Held::AddressOf(self.imported_through(slot)?);
            } else if rest.starts_with(&[0x48, 0x8b, 0x00]) {
                at += 3;
                held = held.loaded()?;
            } else if rest.starts_with(&[0xc3]) {
                return held.value();
            } else {
                return None;
            }
        }
    }

    fn returned_on_aarch64(&self, address: u64, code: &[u8]) -> Option<&str> {
        const KEEPS_THE_RESULT: [u32; 7] = [
            0xd503_245f,
            0xd503_233f,
            0xd503_23bf,
            0xd503_201f,
            0xa9bf_7bfd,
            0x9100_03fd,
            0xa8c1_7bfd,
        ];
        let mut registers = [Held::Nothing; 32];
        for (position, word) in code.as_chunks::<4>().0.iter().enumerate() {
            let word = u32::from_le_bytes(*word);
            let here = address.checked_add(position as u64 * 4)?;
            let target = (word & 0x1f) as usize;
            let source = (word >> 5 & 0x1f) as usize;
            if KEEPS_THE_RESULT.contains(&word) {
                continue;
            }
            if word == 0xd65f_03c0 {
                return registers[0].value();
            }
            if word & 0x9f00_0000 == 0x9000_0000 {
                let pages = i64::from(word >> 5 & 0x7_ffff) << 2 | i64::from(word >> 29 & 3);
                let pages = pages << 43 >> 43;
                registers[target] =
                    Held::Page((here & !0xfff).checked_add_signed(pages.checked_mul(4096)?)?);
            } else if word & 0xffc0_0000 == 0xf940_0000 {
                let offset = u64::from(word >> 10 & 0xfff) * POINTER;
                registers[target] = match registers[source] {
                    Held::Page(page) => {
                        Held::AddressOf(self.imported_through(page.checked_add(offset)?)?)
                    }
                    held if offset == 0 => held.loaded()?,
                    _ => return None,
                };
            } else {
                return None;
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug)]
enum Held<'a> {
    Nothing,
    Page(u64),
    AddressOf(&'a str),
    ValueOf(&'a str),
}

impl<'a> Held<'a> {
    fn loaded(self) -> Option<Self> {
        match self {
            Self::AddressOf(symbol) => Some(Self::ValueOf(symbol)),
            _ => None,
        }
    }

    fn value(self) -> Option<&'a str> {
        match self {
            Self::ValueOf(symbol) => Some(symbol),
            _ => None,
        }
    }
}

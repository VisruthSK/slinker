use crate::filesystem::copy_entry;
use crate::ir::{PackageRole, ProgramIr};
use crate::metadata::Description;
use crate::package::PackageId;
use std::fs;
use std::path::Path;

const LEGAL_FILE_MARKERS: [&str; 6] = [
    "license",
    "licence",
    "copying",
    "copyright",
    "notice",
    "authors",
];

pub(super) fn freeze_licenses<'a>(
    program: &ProgramIr,
    location: impl Fn(PackageId) -> &'a Path,
    target: &Path,
) -> std::io::Result<()> {
    let mut linked = program
        .packages()
        .filter(|(_, package)| package.role() == PackageRole::Linked)
        .map(|(id, package)| (package.identity(), location(id)))
        .collect::<Vec<_>>();
    if linked.is_empty() {
        return Ok(());
    }
    linked.sort_by(|(left, _), (right, _)| left.name.cmp(&right.name));
    let mut note = String::from(
        "This package contains code from the R packages listed below. The DESCRIPTION and \
         license files of each one are in licenses/<package>, next to this file.\n",
    );
    for (identity, installed) in linked {
        note.push_str(&format!("\n{} {}\n", identity.name, identity.version));
        let description = fs::read(installed.join("DESCRIPTION"))?;
        if let Some(license) = Description::parse(&String::from_utf8_lossy(&description)).license()
        {
            note.push_str(&format!("License: {license}\n"));
        }
        let target = target.join("licenses").join(identity.name.as_str());
        copy_entry(&installed.join("DESCRIPTION"), &target.join("DESCRIPTION"))?;
        for entry in fs::read_dir(installed)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && is_legal_file(&entry.file_name().to_string_lossy()) {
                copy_entry(&entry.path(), &target.join(entry.file_name()))?;
            }
        }
    }
    fs::write(target.join("LICENSE.note"), note)?;
    Ok(())
}

fn is_legal_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    LEGAL_FILE_MARKERS
        .iter()
        .any(|marker| name.contains(marker))
}

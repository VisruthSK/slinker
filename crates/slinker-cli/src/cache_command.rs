use clap::{Args, Subcommand};
use slinker_core::cache::{
    Cache, CacheLocation, cache_root, clear_reports, clear_schemas, prune_schemas, remove_report,
    report_bytes, schema_directories,
};
use slinker_core::package::PackageName;
use std::error::Error;

#[derive(Debug, Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    command: CacheCommand,
}

#[derive(Debug, Subcommand)]
enum CacheCommand {
    #[command(about = "Print the cache directory")]
    Dir,
    #[command(about = "Print the cache size")]
    Size,
    #[command(
        about = "Delete everything cached, or everything cached for PKG; the next run rebuilds it"
    )]
    Clean {
        #[arg(value_name = "PKG", value_parser = crate::package_name)]
        packages: Vec<PackageName>,
    },
    #[command(about = "Delete only leftovers from other slinker versions; the current cache stays")]
    Prune,
}

pub fn run(args: &CacheArgs, location: &CacheLocation) -> Result<(), Box<dyn Error>> {
    match &args.command {
        CacheCommand::Dir => {
            let root = cache_root(location).ok_or("the cache is disabled")?;
            println!("{}", root.display());
        }
        CacheCommand::Size => {
            let schemas: u64 = schema_directories(location)
                .iter()
                .map(|schema| schema.bytes)
                .sum();
            println!("{}", size(schemas + report_bytes(location)));
        }
        CacheCommand::Clean { packages } if packages.is_empty() => {
            let removed = clear_schemas(location)? + clear_reports(location)?;
            println!("removed {}", size(removed));
        }
        CacheCommand::Clean { packages } => {
            let mut removed = 0;
            for schema in schema_directories(location) {
                let cache = Cache::new(location.clone(), &schema.schema)?;
                for package in packages {
                    removed += cache.remove_package(package)?;
                }
            }
            for package in packages {
                removed += usize::from(remove_report(location, package)?);
            }
            println!("removed {removed} entries");
        }
        CacheCommand::Prune => println!("removed {}", size(prune_schemas(location)?)),
    }
    Ok(())
}

fn size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)];
    UNITS.iter().find(|(_, unit)| bytes >= *unit).map_or_else(
        || format!("{bytes} B"),
        |(name, unit)| format!("{}.{} {name}", bytes / unit, bytes % unit * 10 / unit),
    )
}

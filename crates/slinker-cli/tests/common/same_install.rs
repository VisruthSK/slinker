use super::{run_r, tree};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SAME_PARTS: &str = r"
environments <- new.env()
hook <- function(name) {
  if (!exists(name, envir = environments, inherits = FALSE)) {
    assign(name, new.env(), envir = environments)
  }
  get(name, envir = environments, inherits = FALSE)
}
stored_objects <- function(base) {
  index <- readRDS(paste0(base, '.rdx'))
  data <- paste0(base, '.rdb')
  bytes <- readBin(data, 'raw', file.size(data))
  lapply(c(index$variables, index$references), function(key) {
    object <- lazyLoadDBfetch(key, data, index$compressed, hook)
    if (is.list(object) && is.list(object$bindings) && 'path' %in% names(object$bindings)) {
      object$bindings$path <- NULL
      return(object)
    }
    bytes[key[1] + seq_len(key[2])]
  })
}
for (database in databases) {
  objects <- lapply(file.path(roots, database), stored_objects)
  stopifnot(length(objects[[1]]) > 0, identical(objects[[1]], objects[[2]]))
}
metadata <- lapply(file.path(roots, 'Meta/package.rds'), function(path) {
  package <- readRDS(path)
  package$Built$Date <- NULL
  package$DESCRIPTION <- package$DESCRIPTION[names(package$DESCRIPTION) != 'Built']
  package
})
stopifnot(identical(metadata[[1]], metadata[[2]]))
";

pub fn assert_same_install(r_home: &Path, left: &Path, right: &Path) {
    let (left_files, left_databases) = files_and_databases(left);
    let (right_files, right_databases) = files_and_databases(right);
    assert_eq!(left_databases, right_databases);
    assert_eq!(
        left_files.keys().collect::<Vec<_>>(),
        right_files.keys().collect::<Vec<_>>()
    );
    for (path, contents) in &left_files {
        assert!(*contents == right_files[path], "{} differs", path.display());
    }
    let quoted = |path: &str| format!("'{}'", path.replace('\\', "/"));
    let databases = left_databases
        .iter()
        .map(|database| quoted(&database.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(", ");
    run_r(
        r_home,
        "",
        &format!(
            "roots <- c({}, {})\ndatabases <- c({databases})\n{SAME_PARTS}",
            quoted(&left.to_string_lossy()),
            quoted(&right.to_string_lossy()),
        ),
    );
}

fn files_and_databases(root: &Path) -> (BTreeMap<PathBuf, Vec<u8>>, Vec<PathBuf>) {
    let mut files = tree(root).into_iter().collect::<BTreeMap<_, _>>();
    let databases = files
        .keys()
        .filter(|path| {
            path.extension().is_some_and(|extension| extension == "rdx")
                && !path.starts_with("help")
        })
        .map(|path| path.with_extension(""))
        .collect::<Vec<_>>();
    for (path, contents) in &mut files {
        let extension = path.extension().and_then(|extension| extension.to_str());
        if path == Path::new("DESCRIPTION") {
            *contents = without_build_time(contents);
        } else if path.starts_with("help")
            || path.starts_with("libs")
            || path == Path::new("Meta/package.rds")
            || matches!(extension, Some("rdb" | "rdx"))
        {
            contents.clear();
        }
    }
    (files, databases)
}

fn without_build_time(description: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(description)
        .lines()
        .filter(|line| !line.starts_with("Built:"))
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

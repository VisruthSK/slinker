arguments <- commandArgs(TRUE)
source <- arguments[[1L]]
frozen <- arguments[[2L]]
description <- arguments[[3L]]
staging <- arguments[[4L]]
library <- arguments[[5L]]

expected <- list(
  .build_packages = c("args", "no.q"),
  .install_packages = c("args", "no.q"),
  .install_package_Rd_objects = c("dir", "outDir", "encoding"),
  .writePkgIndices = c("dir", "outDir"),
  .install_package_indices = c("dir", "outDir")
)
for (name in names(expected)) {
  internal <- get0(name, envir = asNamespace("tools"), inherits = FALSE)
  if (!is.function(internal) || !all(expected[[name]] %in% names(formals(internal)))) {
    stop(
      "R ", getRversion(), " changed tools:::", name,
      "(), which slinker calls to build and install the package",
      call. = FALSE
    )
  }
}

must <- function(succeeded, action) {
  if (!all(succeeded)) stop("could not ", action, call. = FALSE)
}

Sys.setenv(R_DEFAULT_PACKAGES = "")
settings <- Sys.getenv()
mask <- Sys.umask()
work <- getwd()
tools:::.build_packages(
  c("--no-build-vignettes", "--no-manual", "--no-resave-data", source),
  no.q = TRUE
)
setwd(work)
Sys.umask(mask)
current <- Sys.getenv()
Sys.unsetenv(setdiff(names(current), names(settings)))
changed <- names(settings)[!names(settings) %in% names(current) | settings != current[names(settings)]]
if (length(changed)) do.call(Sys.setenv, as.list(settings[changed]))

archive <- list.files(pattern = "[.]tar[.]gz$")
stopifnot(length(archive) == 1L)
utils::untar(archive, exdir = frozen, tar = "internal")
package <- list.files(frozen)
stopifnot(length(package) == 1L)
must(
  file.copy(description, file.path(frozen, package, "DESCRIPTION"), overwrite = TRUE),
  "restore the author's DESCRIPTION"
)
must(dir.create(staging), "create the staging directory")
must(file.copy(file.path(frozen, package), staging, recursive = TRUE), "copy the built source")

staged <- file.path(staging, package)
installed <- file.path(library, package)
builds_html_help <- nzchar(system.file("html", "mean.html", package = "base"))
builds_help_here <- !dir.exists(file.path(staged, "inst")) && !builds_html_help
tools:::.install_packages(
  c(
    "--no-test-load",
    paste0("--library=", library),
    if (builds_help_here) c("--no-help", "--no-demo", "--no-inst"),
    staged
  ),
  no.q = TRUE
)
if (builds_help_here) {
  setwd(staged)
  encoding <- read.dcf("DESCRIPTION", "Encoding")[[1L]]
  tools:::.install_package_Rd_objects(
    ".",
    installed,
    if (is.na(encoding)) "unknown" else encoding
  )
  tools:::.writePkgIndices(staged, installed)
  tools:::.install_package_indices(".", installed)
}
parts <- c("Meta/package.rds", "Meta/nsInfo.rds", "help/AnIndex")
if (length(dir(file.path(staged, "R")))) parts <- c(parts, paste0("R/", package, ".rdb"))
must(file.exists(file.path(installed, parts)), paste("find every part of the installed", package))

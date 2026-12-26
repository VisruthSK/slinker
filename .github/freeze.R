args <- commandArgs(TRUE)
tools:::.build_packages(c("--no-build-vignettes", "--no-manual", "--no-resave-data", args[[1L]]), no.q = TRUE)
archive <- list.files(pattern = "[.]tar[.]gz$")
utils::untar(archive, exdir = args[[2L]], tar = "internal")

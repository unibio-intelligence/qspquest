.weave_vignette <- function(file, ..., output_dir = ".",
                            version = getNamespaceVersion("qspquest")) {
  html <- readLines(file, encoding = "UTF-8")
  html <- gsub("@QSPQUEST_VERSION@", version, html, fixed = TRUE)
  output <- sub("[.]Rhtml$", ".html", basename(file))
  writeLines(enc2utf8(html), file.path(output_dir, output), useBytes = TRUE)
}

# The marked HTML blocks are the same examples readers see in the vignette.
.tangle_vignette <- function(file, ..., output_dir = ".") {
  html <- readLines(file, encoding = "UTF-8")
  start <- which(html == '<pre><code class="r-example">')
  end <- which(html == '</code></pre><!-- end R -->')
  if (!length(start) || length(start) != length(end) || any(end <= start + 1L) ||
      any(end[-length(end)] >= start[-1L]))
    stop("invalid R example blocks in ", basename(file), call. = FALSE)
  code <- unlist(Map(function(first, last) c(html[seq.int(first + 1L, last - 1L)], ""),
                     start, end), use.names = FALSE)
  code <- gsub("&lt;", "<", code, fixed = TRUE)
  code <- gsub("&gt;", ">", code, fixed = TRUE)
  code <- gsub("&amp;", "&", code, fixed = TRUE)
  output <- sub("[.]Rhtml$", ".R", basename(file))
  writeLines(enc2utf8(code), file.path(output_dir, output), useBytes = TRUE)
}

.onLoad <- function(libname, pkgname) {
  tools::vignetteEngine("html", weave = .weave_vignette, tangle = .tangle_vignette,
                        pattern = "[.]Rhtml$", package = pkgname)
}

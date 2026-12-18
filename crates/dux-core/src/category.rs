/// Categoría de un fichero según su extensión: decide el icono y su color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Document,
    Spreadsheet,
    Pdf,
    Executable,
    Text,
    Other,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Folder => "folder",
            Category::Image => "image",
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Archive => "archive",
            Category::Code => "code",
            Category::Document => "document",
            Category::Spreadsheet => "spreadsheet",
            Category::Pdf => "pdf",
            Category::Executable => "executable",
            Category::Text => "text",
            Category::Other => "other",
        }
    }
}

/// `ext` en minúsculas y sin punto.
pub fn category_for_ext(ext: &str) -> Category {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "heic" | "heif"
        | "avif" | "svg" | "psd" | "raw" | "cr2" | "nef" | "arw" | "dng" | "jxl" | "xcf" => {
            Category::Image
        }
        "mp4" | "mov" | "mkv" | "avi" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg" | "flv" | "m2ts"
        | "3gp" | "ogv" => Category::Video,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "mid" | "midi" => {
            Category::Audio
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "cab" | "iso" | "img"
        | "deb" | "rpm" | "jar" | "lz4" | "001" => Category::Archive,
        "rs" | "c" | "h" | "cpp" | "hpp" | "cs" | "js" | "jsx" | "ts" | "tsx" | "py" | "go" | "java"
        | "kt" | "swift" | "rb" | "php" | "html" | "htm" | "css" | "scss" | "json" | "toml"
        | "yaml" | "yml" | "xml" | "sh" | "bash" | "zsh" | "ps1" | "bat" | "cmd" | "lua" | "sql"
        | "vue" | "svelte" | "twig" | "dockerfile" | "mk" => Category::Code,
        "doc" | "docx" | "odt" | "rtf" | "ppt" | "pptx" | "odp" | "epub" => Category::Document,
        "xls" | "xlsx" | "ods" | "csv" | "tsv" => Category::Spreadsheet,
        "pdf" => Category::Pdf,
        "exe" | "msi" | "dll" | "so" | "appimage" | "bin" | "run" | "com" | "dmg" | "apk" => {
            Category::Executable
        }
        "txt" | "md" | "log" | "ini" | "conf" | "cfg" | "env" | "lock" | "nfo" => Category::Text,
        _ => Category::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensiones_conocidas_y_desconocidas() {
        assert_eq!(category_for_ext("rs"), Category::Code);
        assert_eq!(category_for_ext("7z"), Category::Archive);
        assert_eq!(category_for_ext("001"), Category::Archive);
        assert_eq!(category_for_ext("pdf"), Category::Pdf);
        assert_eq!(category_for_ext("zzz"), Category::Other);
        assert_eq!(category_for_ext(""), Category::Other);
    }
}

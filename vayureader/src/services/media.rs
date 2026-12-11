use crate::{error::ApiError, state::AppState};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct StoredPdf {
    pub folder: String,
    pub filename: String,
    pub pdf_url: String,
    pub path: PathBuf,
    pub thumbnail_url: String,
    pub thumbnail_path: PathBuf,
}

pub async fn create_upload_paths(state: &AppState) -> Result<StoredPdf, ApiError> {
    let folder = Uuid::new_v4().to_string();
    let filename = format!("{}.pdf", Uuid::new_v4());
    let thumbnail_filename = format!("{}.jpg", Uuid::new_v4());
    let directory = state.0.config.upload_dir.join(&folder);
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|error| {
            tracing::error!(%error, "failed to create pdf upload directory");
            ApiError::internal()
        })?;
    Ok(StoredPdf {
        folder: folder.clone(),
        filename: filename.clone(),
        pdf_url: format!("/uploads/{folder}/{filename}"),
        path: directory.join(&filename),
        thumbnail_url: format!("/uploads/{folder}/{thumbnail_filename}"),
        thumbnail_path: directory.join(thumbnail_filename),
    })
}

pub async fn sanitize_pdf(
    path: PathBuf,
    semaphore: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<(), ApiError> {
    let permit = semaphore.try_acquire_owned().map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "MEDIA_BUSY",
            "PDF processing capacity is busy; retry shortly",
        )
    })?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        sanitize_pdf_blocking(&path)
    })
    .await
    .map_err(|error| {
        tracing::error!(%error,"pdf worker failed");
        ApiError::internal()
    })?
}

fn sanitize_pdf_blocking(path: &Path) -> Result<(), ApiError> {
    let prefix =
        std::fs::read(path).map_err(|_| ApiError::bad_request("Unable to read uploaded PDF"))?;
    if !prefix.starts_with(b"%PDF-") {
        return Err(ApiError::bad_request("Uploaded file is not a valid PDF"));
    }
    let check = Command::new("qpdf")
        .arg("--check")
        .arg(path)
        .output()
        .map_err(|error| {
            tracing::error!(%error,"qpdf is not available");
            ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "PDF_SCANNER_UNAVAILABLE",
                "PDF scanner is unavailable",
            )
        })?;
    if !check.status.success() {
        return Err(ApiError::bad_request(
            "PDF structure is invalid or unsupported",
        ));
    }
    let directory = path.parent().ok_or_else(ApiError::internal)?;
    let qdf_path = directory.join(format!("{}.qdf", Uuid::new_v4()));
    let qdf = Command::new("qpdf")
        .args(["--qdf", "--object-streams=disable", "--decode-level=all"])
        .arg(path)
        .arg(&qdf_path)
        .output()
        .map_err(|_| ApiError::internal())?;
    if !qdf.status.success() {
        let _ = std::fs::remove_file(&qdf_path);
        return Err(ApiError::bad_request("PDF could not be sanitized"));
    }
    let decompressed = std::fs::read(&qdf_path).map_err(|_| ApiError::internal())?;
    if has_active_content(&decompressed) {
        let _ = std::fs::remove_file(&qdf_path);
        return Err(ApiError::bad_request(
            "PDF contains active or embedded content and was rejected",
        ));
    }
    let sanitized_path = directory.join(format!("{}.clean.pdf", Uuid::new_v4()));
    let rewrite = Command::new("qpdf")
        .args(["--object-streams=generate", "--linearize"])
        .arg(&qdf_path)
        .arg(&sanitized_path)
        .output()
        .map_err(|_| ApiError::internal())?;
    let _ = std::fs::remove_file(&qdf_path);
    if !rewrite.status.success() {
        let _ = std::fs::remove_file(&sanitized_path);
        return Err(ApiError::bad_request("PDF rewrite failed validation"));
    }
    let final_check = std::fs::read(&sanitized_path).map_err(|_| ApiError::internal())?;
    if !final_check.starts_with(b"%PDF-") || has_active_content(&final_check) {
        let _ = std::fs::remove_file(&sanitized_path);
        return Err(ApiError::bad_request(
            "Sanitized PDF failed security validation",
        ));
    }
    std::fs::rename(sanitized_path, path).map_err(|_| ApiError::internal())?;
    Ok(())
}

fn has_active_content(bytes: &[u8]) -> bool {
    const ACTIVE_NAMES: &[&[u8]] = &[
        b"JavaScript",
        b"JS",
        b"OpenAction",
        b"AA",
        b"Launch",
        b"EmbeddedFiles",
        b"RichMedia",
        b"XFA",
    ];

    let mut cursor = 0;
    while cursor < bytes.len() {
        match bytes[cursor] {
            // Ignore PDF comments.
            b'%' => {
                while cursor < bytes.len() && !matches!(bytes[cursor], b'\n' | b'\r') {
                    cursor += 1;
                }
            }
            // Ignore balanced literal strings, including nested strings and escapes.
            b'(' => {
                cursor += 1;
                let mut depth = 1_usize;
                while cursor < bytes.len() && depth > 0 {
                    match bytes[cursor] {
                        b'\\' => cursor = (cursor + 2).min(bytes.len()),
                        b'(' => {
                            depth += 1;
                            cursor += 1;
                        }
                        b')' => {
                            depth -= 1;
                            cursor += 1;
                        }
                        _ => cursor += 1,
                    }
                }
            }
            // `<<` starts a dictionary. A single `<` starts a hex string.
            b'<' if bytes.get(cursor + 1) == Some(&b'<') => {
                cursor += 2;
            }
            b'<' => {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != b'>' {
                    cursor += 1;
                }
                cursor = (cursor + 1).min(bytes.len());
            }
            // PDF names end at a delimiter. Decode #xx escapes before comparing so
            // `/Open#41ction` cannot evade the active-content check.
            b'/' => {
                cursor += 1;
                let mut name = Vec::new();
                while cursor < bytes.len() && !is_pdf_delimiter(bytes[cursor]) {
                    if bytes[cursor] == b'#'
                        && cursor + 2 < bytes.len()
                        && let (Some(high), Some(low)) =
                            (hex_nibble(bytes[cursor + 1]), hex_nibble(bytes[cursor + 2]))
                    {
                        name.push((high << 4) | low);
                        cursor += 3;
                        continue;
                    }
                    name.push(bytes[cursor]);
                    cursor += 1;
                }
                if ACTIVE_NAMES.contains(&name.as_slice()) {
                    return true;
                }
            }
            _ => cursor += 1,
        }
    }
    false
}

fn is_pdf_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        0 | 9
            | 10
            | 12
            | 13
            | 32
            | b'('
            | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub async fn make_thumbnail(
    pdf: PathBuf,
    thumbnail: PathBuf,
    semaphore: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<(), ApiError> {
    let permit = semaphore.try_acquire_owned().map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "MEDIA_BUSY",
            "PDF processing capacity is busy; retry shortly",
        )
    })?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let prefix = thumbnail.with_extension("");
        let output = Command::new("pdftoppm")
            .args([
                "-f",
                "1",
                "-l",
                "1",
                "-singlefile",
                "-jpeg",
                "-scale-to",
                "600",
            ])
            .arg(&pdf)
            .arg(&prefix)
            .output()
            .map_err(|error| {
                tracing::error!(%error,"poppler thumbnail renderer unavailable");
                ApiError::new(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "PDF_RENDERER_UNAVAILABLE",
                    "PDF thumbnail renderer is unavailable",
                )
            })?;
        if !output.status.success() {
            return Err(ApiError::bad_request("Unable to render the first PDF page"));
        }
        let generated = prefix.with_extension("jpg");
        if generated != thumbnail {
            std::fs::rename(generated, &thumbnail).map_err(|_| ApiError::internal())?;
        }
        Ok(())
    })
    .await
    .map_err(|error| {
        tracing::error!(%error,"thumbnail worker failed");
        ApiError::internal()
    })?
}

pub fn safe_upload_path(upload_root: &Path, url: &str) -> Option<PathBuf> {
    let relative = url.strip_prefix("/uploads/")?;
    if relative.contains("..") || relative.contains('\\') || relative.starts_with('/') {
        return None;
    }
    let path = upload_root.join(relative);
    path.starts_with(upload_root).then_some(path)
}

pub async fn remove_upload_folder(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::remove_dir_all(parent).await;
    }
}

#[cfg(test)]
mod tests {
    use super::has_active_content;

    #[test]
    fn detects_active_pdf_name_tokens() {
        assert!(has_active_content(b"<< /OpenAction 5 0 R >>"));
        assert!(has_active_content(b"<< /Open#41ction 5 0 R >>"));
        assert!(has_active_content(br"<< /JS (alert\(1\)) >>"));
    }

    #[test]
    fn ignores_markers_inside_strings_comments_and_hex_strings() {
        assert!(!has_active_content(
            b"(/OpenAction /JavaScript) % /Launch\n<2f4a53>"
        ));
        assert!(!has_active_content(b"<< /JSValue 1 /OpenActionName 2 >>"));
    }
}

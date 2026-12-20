/// `Content-Disposition` that keeps the original name for every browser: an
/// ASCII fallback for old clients plus the RFC 5987 UTF-8 form.
pub(crate) fn content_disposition(disposition: &str, file_name: &str) -> String {
    let fallback: String = file_name
        .chars()
        .map(|c| {
            if (c.is_ascii_graphic() && c != '"' && c != '\\') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "{disposition}; filename=\"{fallback}\"; filename*=UTF-8''{}",
        urlencoding::encode(file_name)
    )
}

#[cfg(test)]
mod tests {
    use super::content_disposition;

    #[test]
    fn control_characters_never_reach_the_header() {
        let header = content_disposition("inline", "a\r\nb.txt");
        assert!(!header.contains('\r') && !header.contains('\n'));
        assert_eq!(
            header,
            "inline; filename=\"a__b.txt\"; filename*=UTF-8''a%0D%0Ab.txt"
        );
    }
}

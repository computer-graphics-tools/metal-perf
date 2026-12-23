/// Offsets of the non-overlapping occurrences of `needle`.
pub fn find_all(
    haystack: &[u8],
    needle: &[u8],
) -> Vec<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return Vec::new();
    }
    let mut offsets = Vec::new();
    let mut pos = 0;
    while let Some(rel) = haystack[pos..].windows(needle.len()).position(|window| window == needle) {
        let offset = pos + rel;
        offsets.push(offset);
        pos = offset + needle.len();
    }
    offsets
}

pub fn contains(
    haystack: &[u8],
    needle: &[u8],
) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}

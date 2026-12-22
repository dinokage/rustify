//! URI batching for the unified `/me/library` endpoints.

/// Maximum number of URIs the unified library endpoints accept per request.
pub const LIBRARY_MAX_URIS: usize = 40;

/// Splits `uris` into consecutive chunks of at most `max` entries, preserving
/// order. A `max` of `0` is treated as `1`; an empty input yields no chunks.
pub fn chunk_uris<U>(uris: &[U], max: usize) -> std::slice::Chunks<'_, U> {
    uris.chunks(max.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_95_into_40_40_15() {
        let uris: Vec<u32> = (0..95).collect();
        let chunks: Vec<&[u32]> = chunk_uris(&uris, LIBRARY_MAX_URIS).collect();
        assert_eq!(
            chunks.iter().map(|c| c.len()).collect::<Vec<_>>(),
            vec![40, 40, 15]
        );
        let flattened: Vec<u32> = chunks.concat();
        assert_eq!(flattened, uris, "order must be preserved");
    }

    #[test]
    fn edge_cases() {
        assert_eq!(chunk_uris::<u8>(&[], LIBRARY_MAX_URIS).count(), 0);
        assert_eq!(chunk_uris(&[1; 40], LIBRARY_MAX_URIS).count(), 1);
        assert_eq!(
            chunk_uris(&[1; 41], LIBRARY_MAX_URIS)
                .map(<[i32]>::len)
                .collect::<Vec<_>>(),
            vec![40, 1]
        );
        // A zero chunk size must not panic.
        assert_eq!(chunk_uris(&[1, 2, 3], 0).count(), 3);
    }
}

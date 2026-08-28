//! `DataRange`, the binary search over one, and the line-reference cache —
//! `src/types.ts:291-295`, `src/utils/matchUtils.ts:88-101` and
//! `src/cache/class/LineReferenceCache.ts`.

/// `DataRange<T>` — `src/types.ts:291-295`. `end` is inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRange<T> {
    pub start: u32,
    pub end: u32,
    pub data: T,
}

/// `findMatchInRange` — `matchUtils.ts:88-101`.
///
/// Binary search, so `items` must be sorted by `start` with no overlaps —
/// which is what both callers guarantee.
pub fn find_match_in_range<T>(index: u32, items: &[DataRange<T>]) -> Option<&DataRange<T>> {
    let mut lo = 0usize;
    let mut hi = items.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let item = &items[mid];
        if index < item.start {
            hi = mid;
        } else if index > item.end {
            lo = mid + 1;
        } else {
            return Some(item);
        }
    }
    None
}

/// The end line the reference gives the last entry — `LineReferenceCache.ts:76`
/// (`(next?.start ?? 100000) - 1`).
const OPEN_ENDED: u32 = 99_999;

/// `LineReferenceCache<T>` — `src/cache/class/LineReferenceCache.ts`.
///
/// "Which thing does line *n* belong to": entries carry only a start line, and
/// each one runs until the next begins. It is built as the file is walked, so
/// [`LineReferenceCache::get`] works on a half-built cache.
#[derive(Debug, Clone)]
pub struct LineReferenceCache<T> {
    entries: Vec<(u32, T)>,
    processed: bool,
}

impl<T> Default for LineReferenceCache<T> {
    fn default() -> LineReferenceCache<T> {
        LineReferenceCache {
            entries: Vec::new(),
            processed: false,
        }
    }
}

impl<T> LineReferenceCache<T> {
    pub fn new() -> LineReferenceCache<T> {
        LineReferenceCache::default()
    }

    /// `put` — `LineReferenceCache.ts:35-40`.
    pub fn put(&mut self, start_line: u32, data: T) {
        self.entries.push((start_line, data));
        self.processed = false;
    }

    /// `get` — `LineReferenceCache.ts:48-56`: the last entry that starts at or
    /// before `line`, stopping at the first that starts after it.
    pub fn get(&self, line: u32) -> Option<&T> {
        let mut found = None;
        for (start, data) in &self.entries {
            if line < *start {
                break;
            }
            found = Some(data);
        }
        found
    }

    /// `getWithRange` — `LineReferenceCache.ts:64-66`, returning
    /// `(start, end, data)`. Sorts and fills in the end lines on first use,
    /// so it is only meaningful once the file has been walked completely.
    pub fn get_with_range(&mut self, line: u32) -> Option<(u32, u32, &T)> {
        if !self.processed {
            self.entries.sort_by_key(|(start, _)| *start);
            self.processed = true;
        }
        let index = self
            .entries
            .iter()
            .rposition(|(start, _)| *start <= line)
            .filter(|index| {
                let end = self
                    .entries
                    .get(index + 1)
                    .map_or(OPEN_ENDED, |(start, _)| start.saturating_sub(1));
                line <= end
            })?;
        let end = self
            .entries
            .get(index + 1)
            .map_or(OPEN_ENDED, |(start, _)| start.saturating_sub(1));
        let (start, data) = &self.entries[index];
        Some((*start, end, data))
    }

    /// `clear` — `LineReferenceCache.ts:86-88`.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.processed = false;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

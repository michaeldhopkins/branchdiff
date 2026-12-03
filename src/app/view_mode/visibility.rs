//! Pure visibility-range computation and exact-capacity view-mode builders.
//!
//! Represents visible line indices as sorted, disjoint, non-adjacent half-open
//! ranges instead of dense `Vec<bool>` masks, avoiding intermediate mask
//! allocations and letting output `Vec`s pre-allocate their exact final size.

use std::cmp::Ordering;
use std::ops::Range;

use crate::comments::AnchoredComments;
use crate::diff::DiffLine;

use super::super::DisplayableItem;

pub(super) const CONTEXT_LINES: usize = 5;

/// Compute sorted, disjoint, non-adjacent visible line-index ranges around
/// every "interesting" line (within `CONTEXT_LINES` on either side).
/// Headers and commented lines are always interesting.
pub(super) fn visible_ranges(
    lines: &[DiffLine],
    comments: &AnchoredComments,
    is_interesting: impl Fn(&DiffLine) -> bool,
) -> Vec<Range<usize>> {
    let n = lines.len();
    let has_comments = !comments.is_empty();
    let mut ranges: Vec<Range<usize>> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        if line.source.is_header()
            || is_interesting(line)
            || (has_comments && comments.for_line(i).is_some())
        {
            let start = i.saturating_sub(CONTEXT_LINES);
            let end = (i + CONTEXT_LINES + 1).min(n);
            if let Some(last) = ranges.last_mut()
                && start <= last.end
            {
                last.end = end;
            } else {
                ranges.push(start..end);
            }
            if end == n {
                break;
            }
        }
    }

    ranges
}

/// Remove file sections where `has_match` never holds (used by CommitOnly and
/// BookmarkOnly modes so headers of untouched files do not pull in context).
pub(super) fn suppress_unmatched_file_sections(
    lines: &[DiffLine],
    ranges: Vec<Range<usize>>,
    has_match: impl Fn(&DiffLine) -> bool,
) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }

    let mut cuts: Vec<Range<usize>> = Vec::new();
    let mut file_start: Option<usize> = None;
    let mut matched = false;

    for (i, line) in lines.iter().enumerate() {
        if line.source.is_header() {
            if let Some(start) = file_start
                && !matched
            {
                cuts.push(start..i);
            }
            file_start = Some(i);
            matched = false;
        } else if has_match(line) {
            matched = true;
        }
    }
    if let Some(start) = file_start
        && !matched
    {
        cuts.push(start..lines.len());
    }

    if cuts.is_empty() {
        return ranges;
    }

    subtract_sorted_ranges(&ranges, &cuts)
}

/// Subtract sorted, disjoint `cuts` from sorted, disjoint, non-adjacent `ranges`.
pub(super) fn subtract_sorted_ranges(
    ranges: &[Range<usize>],
    cuts: &[Range<usize>],
) -> Vec<Range<usize>> {
    let mut out = Vec::with_capacity(ranges.len());
    let mut ci = 0;

    for r in ranges {
        let mut cur_start = r.start;
        let cur_end = r.end;

        while ci < cuts.len() && cuts[ci].end <= cur_start {
            ci += 1;
        }

        let mut j = ci;
        while j < cuts.len() && cuts[j].start < cur_end {
            let cut = &cuts[j];
            if cut.is_empty() {
                j += 1;
                continue;
            }
            if cut.start > cur_start {
                out.push(cur_start..cut.start);
            }
            if cut.end >= cur_end {
                cur_start = cur_end;
                break;
            }
            cur_start = cut.end;
            j += 1;
        }

        if cur_start < cur_end {
            out.push(cur_start..cur_end);
        }
    }

    out
}

/// Return true if `idx` falls within one of the sorted, disjoint `ranges`.
pub(super) fn ranges_contain(ranges: &[Range<usize>], idx: usize) -> bool {
    ranges
        .binary_search_by(|r| {
            if idx < r.start {
                Ordering::Greater
            } else if idx >= r.end {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

/// Exact output length for a visibility-filtered list built from sorted,
/// disjoint, non-adjacent `ranges` over a slice of `total_lines`.
pub(super) fn output_len(
    ranges: &[Range<usize>],
    total_lines: usize,
    include_leading_elided: bool,
) -> usize {
    let Some(first) = ranges.first() else {
        return 0;
    };
    let last = ranges.last().expect("non-empty ranges has last");
    let shown: usize = ranges.iter().map(Range::len).sum();
    let leading = usize::from(include_leading_elided && first.start > 0);
    let internal_gaps = ranges.len() - 1;
    let trailing = usize::from(last.end < total_lines);
    shown + leading + internal_gaps + trailing
}

/// Build cloned visible lines and their original-index mapping, with exact
/// upfront allocation and no intermediate `Vec` reallocations.
pub(super) fn build_lines_with_mapping(
    lines: &[DiffLine],
    ranges: &[Range<usize>],
) -> (Vec<DiffLine>, Vec<Option<usize>>) {
    let cap = output_len(ranges, lines.len(), false);
    let mut result = Vec::with_capacity(cap);
    let mut index_map = Vec::with_capacity(cap);

    let mut prev_end: Option<usize> = None;
    for r in ranges {
        if let Some(last_end) = prev_end {
            result.push(DiffLine::elided(r.start - last_end));
            index_map.push(None);
        }
        result.extend_from_slice(&lines[r.clone()]);
        index_map.extend(r.clone().map(Some));
        prev_end = Some(r.end);
    }

    if let Some(last_end) = prev_end
        && lines.len() > last_end
    {
        result.push(DiffLine::elided(lines.len() - last_end));
        index_map.push(None);
    }

    (result, index_map)
}

/// Build only the filtered-index -> original-index mapping (`None` for elided
/// markers), avoiding `DiffLine` clones when only index translation is needed.
pub(super) fn build_index_mapping(lines_len: usize, ranges: &[Range<usize>]) -> Vec<Option<usize>> {
    let cap = output_len(ranges, lines_len, false);
    let mut index_map = Vec::with_capacity(cap);

    let mut prev_end: Option<usize> = None;
    for r in ranges {
        if prev_end.is_some() {
            index_map.push(None);
        }
        index_map.extend(r.clone().map(Some));
        prev_end = Some(r.end);
    }

    if let Some(last_end) = prev_end
        && lines_len > last_end
    {
        index_map.push(None);
    }

    index_map
}

/// Build `DisplayableItem`s (indices + elided markers) with exact upfront allocation.
pub(super) fn build_items(lines_len: usize, ranges: &[Range<usize>]) -> Vec<DisplayableItem> {
    let cap = output_len(ranges, lines_len, true);
    let mut result = Vec::with_capacity(cap);

    let mut prev_end: Option<usize> = None;
    for r in ranges {
        match prev_end {
            Some(last_end) => result.push(DisplayableItem::Elided(r.start - last_end)),
            None if r.start > 0 => result.push(DisplayableItem::Elided(r.start)),
            None => {}
        }
        result.extend(r.clone().map(DisplayableItem::Line));
        prev_end = Some(r.end);
    }

    if let Some(last_end) = prev_end
        && lines_len > last_end
    {
        result.push(DisplayableItem::Elided(lines_len - last_end));
    }

    result
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::diff::LineSource;

    fn oracle_mask(lines: &[DiffLine], is_interesting: impl Fn(&DiffLine) -> bool) -> Vec<bool> {
        let interesting: Vec<bool> =
            lines.iter().map(|line| line.source.is_header() || is_interesting(line)).collect();
        let mut show = vec![false; lines.len()];
        for (i, &int) in interesting.iter().enumerate() {
            if int {
                let start = i.saturating_sub(CONTEXT_LINES);
                let end = (i + CONTEXT_LINES + 1).min(lines.len());
                for item in &mut show[start..end] {
                    *item = true;
                }
            }
        }
        show
    }

    fn oracle_suppress(
        lines: &[DiffLine],
        show: &mut [bool],
        has_match: impl Fn(&DiffLine) -> bool,
    ) {
        let mut file_start: Option<usize> = None;
        let mut matched = false;
        for (i, line) in lines.iter().enumerate() {
            if line.source.is_header() {
                if let Some(start) = file_start
                    && !matched
                {
                    for s in &mut show[start..i] {
                        *s = false;
                    }
                }
                file_start = Some(i);
                matched = false;
            } else if has_match(line) {
                matched = true;
            }
        }
        if let Some(start) = file_start
            && !matched
        {
            for s in &mut show[start..] {
                *s = false;
            }
        }
    }

    fn oracle_lines_and_map(
        lines: &[DiffLine],
        show: &[bool],
    ) -> (Vec<String>, Vec<Option<usize>>) {
        let mut contents = Vec::new();
        let mut map = Vec::new();
        let mut last_shown: Option<usize> = None;
        for (i, line) in lines.iter().enumerate() {
            if show[i] {
                if let Some(last) = last_shown {
                    let gap = i - last - 1;
                    if gap > 0 {
                        contents.push(DiffLine::elided(gap).content);
                        map.push(None);
                    }
                }
                contents.push(line.content.clone());
                map.push(Some(i));
                last_shown = Some(i);
            }
        }
        if let Some(last) = last_shown {
            let trailing_hidden = (last + 1..lines.len()).filter(|&i| !show[i]).count();
            if trailing_hidden > 0 {
                contents.push(DiffLine::elided(trailing_hidden).content);
                map.push(None);
            }
        }
        (contents, map)
    }

    fn oracle_items(lines_len: usize, show: &[bool]) -> Vec<DisplayableItem> {
        let mut out = Vec::new();
        let mut last_shown: Option<usize> = None;
        for (i, &shown) in show.iter().enumerate() {
            if shown {
                if let Some(last) = last_shown {
                    let gap = i - last - 1;
                    if gap > 0 {
                        out.push(DisplayableItem::Elided(gap));
                    }
                } else if i > 0 {
                    out.push(DisplayableItem::Elided(i));
                }
                out.push(DisplayableItem::Line(i));
                last_shown = Some(i);
            }
        }
        if let Some(last) = last_shown {
            let trailing_hidden = (last + 1..lines_len).filter(|&i| !show[i]).count();
            if trailing_hidden > 0 {
                out.push(DisplayableItem::Elided(trailing_hidden));
            }
        }
        out
    }

    fn line_from_kind(kind: u8, idx: usize) -> DiffLine {
        match kind {
            0 => DiffLine::file_header(&format!("f{idx}.rs")),
            1 => DiffLine::new(LineSource::Staged, format!("s{idx}"), '+', Some(idx + 1)),
            2 => DiffLine::new(LineSource::Committed, format!("c{idx}"), '+', Some(idx + 1)),
            _ => DiffLine::new(LineSource::Base, format!("b{idx}"), ' ', Some(idx + 1)),
        }
    }

    #[test]
    fn empty_input_produces_empty_ranges_and_zero_capacity_outputs() {
        let comments = AnchoredComments::default();
        let ranges = visible_ranges(&[], &comments, |l| l.source.is_change());
        assert!(ranges.is_empty());
        assert_eq!(output_len(&ranges, 0, false), 0);
        assert_eq!(output_len(&ranges, 0, true), 0);
        let (lines, map) = build_lines_with_mapping(&[], &ranges);
        assert!(lines.is_empty());
        assert!(map.is_empty());
        assert!(build_items(0, &ranges).is_empty());
    }

    #[test]
    fn subtract_sorted_ranges_splits_trims_and_skips_empty_cuts() {
        let ranges = vec![0..20, 30..40];
        let cuts = vec![5..5, 4..8, 12..15, 25..35, 38..50];
        let result = subtract_sorted_ranges(&ranges, &cuts);
        assert_eq!(result, vec![0..4, 8..12, 15..20, 35..38]);
        assert!(ranges_contain(&result, 0));
        assert!(!ranges_contain(&result, 4));
        assert!(ranges_contain(&result, 8));
        assert!(!ranges_contain(&result, 12));
        assert!(ranges_contain(&result, 37));
        assert!(!ranges_contain(&result, 38));
    }

    #[test]
    fn build_outputs_exact_capacity_with_gaps_and_trailing_elided() {
        let lines: Vec<DiffLine> = (0..40)
            .map(|i| {
                let kind = if i == 10 || i == 30 { 1 } else { 3 };
                line_from_kind(kind, i)
            })
            .collect();
        let comments = AnchoredComments::default();
        let ranges = visible_ranges(&lines, &comments, |l| l.source.is_change());
        assert_eq!(ranges, vec![5..16, 25..36]);

        let (built, map) = build_lines_with_mapping(&lines, &ranges);
        assert_eq!(built.len(), built.capacity(), "result should allocate exact capacity");
        assert_eq!(map.len(), map.capacity(), "index_map should allocate exact capacity");
        assert_eq!(built.len(), 11 + 1 + 11 + 1);

        let items = build_items(lines.len(), &ranges);
        assert_eq!(items.len(), items.capacity(), "items should allocate exact capacity");
        assert_eq!(items.len(), 1 + 11 + 1 + 11 + 1);

        let map_only = build_index_mapping(lines.len(), &ranges);
        assert_eq!(map_only.len(), map_only.capacity());
        assert_eq!(map_only, map);
    }

    #[test]
    fn adjacent_context_windows_merge_into_one_range_without_elided_gap() {
        // Interesting lines at 0 (window 0..6) and 11 (window 6..17) meet at index 6.
        let lines: Vec<DiffLine> =
            (0..17).map(|i| line_from_kind(if i == 0 || i == 11 { 1 } else { 3 }, i)).collect();
        let comments = AnchoredComments::default();
        let ranges = visible_ranges(&lines, &comments, |l| l.source.is_change());
        assert_eq!(ranges, vec![0..17]);
        let (built, map) = build_lines_with_mapping(&lines, &ranges);
        assert_eq!(built.len(), 17);
        assert_eq!(built.capacity(), 17);
        assert_eq!(map.len(), 17);
        assert_eq!(map.capacity(), 17);
    }

    proptest! {
        #[test]
        fn context_ranges_match_bool_mask_oracle(kinds in prop::collection::vec(0u8..8, 0..80)) {
            let lines: Vec<DiffLine> = kinds
                .iter()
                .enumerate()
                .map(|(i, &k)| line_from_kind(k, i))
                .collect();
            let comments = AnchoredComments::default();
            let pred = |l: &DiffLine| l.source.is_change();

            let ranges = visible_ranges(&lines, &comments, pred);
            let mask = oracle_mask(&lines, pred);

            // Ranges must be sorted, non-empty, and strictly non-adjacent.
            for r in &ranges {
                prop_assert!(r.start < r.end && r.end <= lines.len());
            }
            for pair in ranges.windows(2) {
                prop_assert!(pair[0].end < pair[1].start);
            }
            for (i, &expected) in mask.iter().enumerate() {
                prop_assert_eq!(ranges_contain(&ranges, i), expected);
            }

            let (built, map) = build_lines_with_mapping(&lines, &ranges);
            prop_assert_eq!(built.len(), built.capacity());
            prop_assert_eq!(map.len(), map.capacity());
            let (exp_contents, exp_map) = oracle_lines_and_map(&lines, &mask);
            let got_contents: Vec<String> = built.into_iter().map(|l| l.content).collect();
            prop_assert_eq!(got_contents, exp_contents);
            prop_assert_eq!(&map, &exp_map);

            let map_only = build_index_mapping(lines.len(), &ranges);
            prop_assert_eq!(map_only.len(), map_only.capacity());
            prop_assert_eq!(map_only, map);

            let items = build_items(lines.len(), &ranges);
            prop_assert_eq!(items.len(), items.capacity());
            prop_assert_eq!(items, oracle_items(lines.len(), &mask));
        }

        #[test]
        fn commit_only_suppression_matches_bool_mask_oracle(kinds in prop::collection::vec(0u8..8, 0..80)) {
            let lines: Vec<DiffLine> = kinds
                .iter()
                .enumerate()
                .map(|(i, &k)| line_from_kind(k, i))
                .collect();
            let comments = AnchoredComments::default();
            let pred = |l: &DiffLine| l.is_current_commit();

            let ranges = suppress_unmatched_file_sections(
                &lines,
                visible_ranges(&lines, &comments, pred),
                pred,
            );
            let mut mask = oracle_mask(&lines, pred);
            oracle_suppress(&lines, &mut mask, pred);

            for r in &ranges {
                prop_assert!(r.start < r.end && r.end <= lines.len());
            }
            for pair in ranges.windows(2) {
                prop_assert!(pair[0].end < pair[1].start);
            }
            for (i, &expected) in mask.iter().enumerate() {
                prop_assert_eq!(ranges_contain(&ranges, i), expected);
            }

            let (built, map) = build_lines_with_mapping(&lines, &ranges);
            prop_assert_eq!(built.len(), built.capacity());
            prop_assert_eq!(map.len(), map.capacity());
            let (exp_contents, exp_map) = oracle_lines_and_map(&lines, &mask);
            let got_contents: Vec<String> = built.into_iter().map(|l| l.content).collect();
            prop_assert_eq!(got_contents, exp_contents);
            prop_assert_eq!(&map, &exp_map);

            let map_only = build_index_mapping(lines.len(), &ranges);
            prop_assert_eq!(map_only.len(), map_only.capacity());
            prop_assert_eq!(map_only, map);

            let items = build_items(lines.len(), &ranges);
            prop_assert_eq!(items.len(), items.capacity());
            prop_assert_eq!(items, oracle_items(lines.len(), &mask));
        }
    }
}

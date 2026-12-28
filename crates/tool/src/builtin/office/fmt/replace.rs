//! Cross-run in-place text replacement.
//!
//! A logical text group is a DOCX paragraph (`w:p`), an XLSX shared string or
//! inline-string rich-text group (`si`/`is`), or a PPTX paragraph (`a:p`).
//! The text of every run inside a group is stitched into one logical string
//! before matching, so wording another editor split across several runs (with
//! proof-err, bookmark or run-property markup in between) is still found. The
//! replacement lands in the first covered run; later covered runs keep their
//! opening tag and any residual text, so run properties and untouched wording
//! survive. Content handled here is already XML-escaped by callers.

/// One `<tag>content</tag>` text element located inside a logical group.
struct TextNode<'a> {
    open_start: usize,
    open_end: usize,
    close_start: usize,
    close_end: usize,
    text: &'a str,
}

/// Locate every `<text_tag ...>content</text_tag>` element in `group`, in
/// document order. Self-closing elements are skipped; tag-name boundaries are
/// respected (`<w:t` does not match `<w:tcPr>`).
fn scan_text_nodes<'a>(group: &'a str, text_tag: &str) -> Vec<TextNode<'a>> {
    let open = format!("<{text_tag}");
    let close = format!("</{text_tag}>");
    let mut nodes = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = group[cursor..].find(&open) {
        let start = cursor + rel;
        let after = group.as_bytes().get(start + open.len()).copied();
        let boundary_ok = matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        );
        if !boundary_ok {
            cursor = start + open.len();
            continue;
        }
        let Some(gt) = group[start..].find('>') else {
            break;
        };
        let open_end = start + gt + 1;
        if group.as_bytes().get(open_end - 2) == Some(&b'/') {
            cursor = open_end;
            continue;
        }
        let Some(rel_close) = group[open_end..].find(&close) else {
            break;
        };
        let content_start = open_end;
        let content_end = open_end + rel_close;
        let close_start = content_end;
        let close_end = close_start + close.len();
        nodes.push(TextNode {
            open_start: start,
            open_end,
            close_start,
            close_end,
            text: &group[content_start..content_end],
        });
        cursor = close_end;
    }
    nodes
}

/// Replace every non-overlapping occurrence of `needle` with `replacement`
/// across the text runs of each logical group in `xml`.
///
/// Returns the new XML and the occurrence count.
pub(crate) fn replace_in_grouped_elements(
    xml: &str,
    group_tag: &str,
    text_tag: &str,
    needle: &str,
    replacement: &str,
) -> (String, usize) {
    let group_open = format!("<{group_tag}");
    let group_close = format!("</{group_tag}>");
    let close_len = group_close.len();
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;
    let mut hits = 0usize;
    while let Some(rel) = xml[cursor..].find(&group_open) {
        let start = cursor + rel;
        let after = xml.as_bytes().get(start + group_open.len()).copied();
        let boundary_ok = matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        );
        if !boundary_ok {
            cursor = start + group_open.len();
            continue;
        }
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let open_end = start + gt + 1;
        if xml.as_bytes().get(open_end - 2) == Some(&b'/') {
            out.push_str(&xml[cursor..open_end]);
            cursor = open_end;
            continue;
        }
        let Some(rel_close) = xml[open_end..].find(&group_close) else {
            break;
        };
        let group_end = open_end + rel_close + close_len;
        let group_xml = &xml[start..group_end];
        let nodes = scan_text_nodes(group_xml, text_tag);

        let logic: String = nodes.iter().map(|node| node.text).collect();
        let mut matches: Vec<(usize, usize)> = Vec::new();
        let mut at = 0usize;
        while let Some(rel) = logic[at..].find(needle) {
            let lo = at + rel;
            let hi = lo + needle.len();
            matches.push((lo, hi));
            at = hi;
        }

        out.push_str(&xml[cursor..start]);
        if matches.is_empty() || nodes.is_empty() {
            out.push_str(group_xml);
        } else {
            hits += matches.len();
            // Per-node removed intervals and replacement insertion points.
            let mut removed: Vec<Vec<(usize, usize)>> = vec![Vec::new(); nodes.len()];
            let mut inserts: Vec<Vec<(usize, &str)>> = vec![Vec::new(); nodes.len()];
            for &(lo, hi) in &matches {
                let mut first = None;
                let mut byte = 0usize;
                for (index, node) in nodes.iter().enumerate() {
                    if lo < byte + node.text.len() {
                        first = Some(index);
                        break;
                    }
                    byte += node.text.len();
                }
                let mut last = None;
                byte = 0;
                for (index, node) in nodes.iter().enumerate() {
                    if hi <= byte + node.text.len() {
                        last = Some(index);
                        break;
                    }
                    byte += node.text.len();
                }
                let (first, last) = match (first, last) {
                    (Some(a), Some(b)) => (a, b),
                    _ => continue,
                };
                let mut node_byte = 0usize;
                for (index, node) in nodes.iter().enumerate() {
                    let n_start = node_byte;
                    let n_end = node_byte + node.text.len();
                    if index < first || index > last {
                        // Outside this hit: keep the run exactly as is.
                    } else if index == first {
                        let local_lo = lo - n_start;
                        let local_hi = if first == last { hi - n_start } else { n_end };
                        removed[index].push((local_lo, local_hi));
                        inserts[index].push((local_lo, replacement));
                    } else if index == last {
                        let local_hi = hi - n_start;
                        removed[index].push((0, local_hi));
                    } else {
                        removed[index].push((0, n_end - n_start));
                    }
                    node_byte = n_end;
                }
            }

            let mut rebuilt = String::with_capacity(group_xml.len());
            rebuilt.push_str(&group_xml[..nodes[0].open_start]);
            for (index, node) in nodes.iter().enumerate() {
                rebuilt.push_str(&group_xml[node.open_start..node.open_end]);
                // Keep untouched segments; the replacement is written into the
                // first covered run of each hit.
                let mut cuts: Vec<usize> = Vec::new();
                cuts.push(0);
                cuts.push(node.text.len());
                for &(s, e) in &removed[index] {
                    cuts.push(s);
                    cuts.push(e);
                }
                cuts.sort_unstable();
                cuts.dedup();
                let insert_at = |offset: usize| -> Option<&str> {
                    inserts[index]
                        .iter()
                        .find(|(o, _)| *o == offset)
                        .map(|(_, r)| *r)
                };
                let mut final_text = String::new();
                if let Some(ins) = insert_at(0) {
                    final_text.push_str(ins);
                }
                for window in cuts.windows(2) {
                    let (x, y) = (window[0], window[1]);
                    let covered = removed[index].iter().any(|&(s, e)| x >= s && y <= e);
                    if !covered && x < y {
                        final_text.push_str(&node.text[x..y]);
                    }
                    if let Some(ins) = insert_at(y) {
                        final_text.push_str(ins);
                    }
                }
                rebuilt.push_str(&final_text);
                rebuilt.push_str(&group_xml[node.close_start..node.close_end]);
                if let Some(next) = nodes.get(index + 1) {
                    rebuilt.push_str(&group_xml[node.close_end..next.open_start]);
                }
            }
            let last_node = &nodes[nodes.len() - 1];
            rebuilt.push_str(&group_xml[last_node.close_end..]);
            out.push_str(&rebuilt);
        }
        cursor = group_end;
    }
    out.push_str(&xml[cursor..]);
    (out, hits)
}

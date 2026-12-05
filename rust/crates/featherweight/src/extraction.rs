//! Port of `src/pdf/extraction/pdf-inspector.ts` and `src/pdf/inspection.ts`.
//!
//! Uses the `pdf-inspector` crate the TypeScript port reaches through its napi
//! binding, pinned to the same build, so extracted items match exactly.
use std::collections::HashSet;

use pdf_inspector::TextItem;
use pdf_inspector::types::ItemType;

use crate::core::positioned_text::{
    PositionedText, PositionedTextBounds, PositionedTextFont, PositionedTextItem, PositionedTextStyle, SourceMethod,
};
use crate::error::{PdfExtractionError, PdfInspectionError};

/// Port of `PdfInspection`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PdfInspection {
    pub page_count: usize,
    pub pages_needing_ocr: Vec<usize>,
    /// Scanned pages read from the invisible text layer an OCR tool added:
    /// their words are the OCR's, misreadings included. 0-based, ascending.
    pub ocr_text_pages: Vec<usize>,
}

impl PdfInspection {
    /// The default page routes: `(native, ocr)`, with every page that has
    /// usable embedded text routed natively and the rest to OCR. Both ascending.
    pub fn page_routes(&self) -> (Vec<usize>, Vec<usize>) {
        (0..self.page_count).partition(|page_index| !self.pages_needing_ocr.contains(page_index))
    }
}

/// Port of `inspectScreenplayPdf`: physical page count and the 0-based pages
/// that have no usable embedded text.
pub fn inspect_screenplay_pdf(pdf_bytes: &[u8]) -> Result<PdfInspection, PdfInspectionError> {
    let classification =
        pdf_inspector::classify_pdf_mem(pdf_bytes).map_err(|cause| PdfInspectionError { cause: Box::new(cause) })?;
    let page_count = classification.page_count as usize;
    let mut seen = HashSet::new();

    for &page_index in &classification.pages_needing_ocr {
        if page_index as usize >= page_count || !seen.insert(page_index) {
            return Err(PdfInspectionError {
                cause: "Native PDF classification has invalid OCR pages.".into(),
            });
        }
    }

    let flagged: Vec<usize> = classification.pages_needing_ocr.iter().map(|&p| p as usize).collect();
    let with_text_layer = text_layer_pages(pdf_bytes, &flagged);

    let mut ocr_text_pages: Vec<usize> = with_text_layer.iter().copied().collect();
    ocr_text_pages.sort_unstable();

    Ok(PdfInspection {
        page_count,
        pages_needing_ocr: flagged
            .into_iter()
            .filter(|page| !with_text_layer.contains(page))
            .collect(),
        ocr_text_pages,
    })
}

/// Letters and digits a page's text must hold to count as readable text.
const MIN_PAGE_TEXT_CHARS: usize = 20;

/// The 0-based pages among `page_indexes` whose invisible text layer (the words
/// an OCR tool lays behind a scanned image) holds readable text. A failed read
/// leaves the pages to OCR, as before.
fn text_layer_pages(pdf_bytes: &[u8], page_indexes: &[usize]) -> HashSet<usize> {
    if page_indexes.is_empty() {
        return HashSet::new();
    }
    match invisible_items(pdf_bytes, page_indexes) {
        Ok(items) => readable_pages(&items),
        Err(_) => HashSet::new(),
    }
}

fn invisible_items(pdf_bytes: &[u8], page_indexes: &[usize]) -> Result<Vec<TextItem>, pdf_inspector::PdfError> {
    let page_filter: HashSet<u32> = page_indexes.iter().map(|&index| index as u32 + 1).collect();
    let options = pdf_inspector::extractor::PositionOptions::new().include_invisible(true);
    pdf_inspector::extractor::extract_text_with_positions_mem_with_options(pdf_bytes, Some(&page_filter), options)
}

/// 0-based pages whose text items hold at least [`MIN_PAGE_TEXT_CHARS`].
fn readable_pages(items: &[TextItem]) -> HashSet<usize> {
    let mut counts: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for item in items.iter().filter(|item| matches!(item.item_type, ItemType::Text)) {
        *counts.entry(item.page as usize - 1).or_default() += item.text.chars().filter(|c| c.is_alphanumeric()).count();
    }
    counts
        .into_iter()
        .filter(|&(_, count)| count >= MIN_PAGE_TEXT_CHARS)
        .map(|(page, _)| page)
        .collect()
}

/// Port of `extractPositionedPdfText`. `page_indexes` are 0-based; `None`
/// extracts every page.
///
/// A requested page with no readable visible text is read again with its
/// invisible text layer, so a scanned page an OCR tool made searchable keeps
/// its words. Pages with visible text are never changed.
pub fn extract_positioned_pdf_text(
    pdf_bytes: &[u8],
    page_indexes: Option<&[usize]>,
) -> Result<PositionedText, PdfExtractionError> {
    let page_filter: Option<HashSet<u32>> =
        page_indexes.map(|indexes| indexes.iter().map(|&index| index as u32 + 1).collect());
    let native_items = pdf_inspector::extractor::extract_text_with_positions_mem_pages(pdf_bytes, page_filter.as_ref())
        .map_err(|cause| PdfExtractionError::ExtractionFailed(Box::new(cause)))?;

    let mut positioned = translate_pdf_inspector_text_items(&native_items)?;
    let readable = readable_pages(&native_items);
    let requested: Vec<usize> = match page_indexes {
        Some(indexes) => indexes.to_vec(),
        None => {
            let pages: HashSet<usize> = native_items.iter().map(|item| item.page as usize - 1).collect();
            pages.into_iter().collect()
        }
    };
    let mut blank: Vec<usize> = requested.into_iter().filter(|page| !readable.contains(page)).collect();
    if blank.is_empty() {
        return Ok(positioned);
    }
    blank.sort_unstable();
    let Ok(hidden_items) = invisible_items(pdf_bytes, &blank) else {
        return Ok(positioned);
    };
    let recovered = readable_pages(&hidden_items);
    if recovered.is_empty() {
        return Ok(positioned);
    }
    let offset = native_items.len();
    let mut hidden = translate_pdf_inspector_text_items(&hidden_items)?;
    hidden.items.retain(|item| recovered.contains(&item.page_index));
    for &page in &recovered {
        fit_monospace_widths(&mut hidden.items, page);
    }
    for item in &mut hidden.items {
        item.style = PositionedTextStyle::default();
    }
    positioned.items.retain(|item| !recovered.contains(&item.page_index));
    positioned
        .items
        .extend(hidden.items.into_iter().map(|item| PositionedTextItem {
            source_index: item.source_index + offset,
            ..item
        }));
    positioned
        .items
        .sort_by_key(|item| (item.page_index, item.source_index));
    Ok(positioned)
}

/// Fewest word pairs a page needs before its character pitch is trusted.
const MIN_PITCH_SAMPLES: usize = 8;

/// Size the words of one OCR page from its character pitch.
///
/// An OCR text layer places each word where the scan shows it but draws it in
/// its own font, whose glyphs are narrower than the typewriter's, so the gap
/// after every word looks like a column break. Scripts from a typewriter are
/// monospaced: the distance from one word's start to the next, over the
/// characters between them (the space included), is the pitch. The page's
/// median pitch gives every word its real width. Pages without enough
/// neighbouring words are left as they are.
fn fit_monospace_widths(items: &mut [PositionedTextItem], page_index: usize) {
    let mut on_page: Vec<usize> = (0..items.len())
        .filter(|&i| items[i].page_index == page_index)
        .collect();
    on_page.sort_by(|&a, &b| {
        let (left, right) = (&items[a].bounds, &items[b].bounds);
        right
            .y
            .partial_cmp(&left.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.x.partial_cmp(&right.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut pitches: Vec<f64> = on_page
        .windows(2)
        .filter_map(|pair| {
            let (left, right) = (&items[pair[0]], &items[pair[1]]);
            let chars = left.text.chars().count();
            let same_line = (left.bounds.y - right.bounds.y).abs() < left.font.size / 4.0;
            if !same_line || chars < 2 || !left.text.ends_with(' ') {
                return None;
            }
            let pitch = (right.bounds.x - left.bounds.x) / chars as f64;
            let plausible = pitch > left.font.size * 0.3 && pitch < left.font.size * 0.9;
            plausible.then_some(pitch)
        })
        .collect();
    if pitches.len() < MIN_PITCH_SAMPLES {
        return;
    }
    pitches.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pitch = pitches[pitches.len() / 2];
    for &index in &on_page {
        let item = &mut items[index];
        let visible = item.text.trim_end().chars().count();
        if visible > 0 {
            item.bounds.width = visible as f64 * pitch;
        }
    }
}

/// Port of `translatePdfInspectorTextItems`. `sourceIndex` counts every native
/// item, including the non-text items that are skipped.
pub fn translate_pdf_inspector_text_items(items: &[TextItem]) -> Result<PositionedText, PdfExtractionError> {
    let mut translated = Vec::with_capacity(items.len());

    for (source_index, item) in items.iter().enumerate() {
        if !matches!(item.item_type, ItemType::Text) {
            continue;
        }

        assert_valid_text_item(item)?;
        translated.push(PositionedTextItem {
            source_index,
            source_method: SourceMethod::EmbeddedText,
            page_index: item.page as usize - 1,
            text: item.text.clone(),
            bounds: PositionedTextBounds {
                x: item.x as f64,
                y: item.y as f64,
                width: item.width as f64,
                height: item.height as f64,
            },
            font: PositionedTextFont {
                name: item.font.clone(),
                size: item.font_size as f64,
            },
            style: PositionedTextStyle {
                bold: item.is_bold,
                italic: item.is_italic,
                underline: item.is_underline,
                strikeout: item.is_strikeout,
            },
        });
    }

    Ok(PositionedText { items: translated })
}

fn assert_valid_text_item(item: &TextItem) -> Result<(), PdfExtractionError> {
    if item.page < 1 {
        return Err(PdfExtractionError::ItemTranslationFailed(
            "Native PDF text item has an invalid page.",
        ));
    }

    let numbers = [item.x, item.y, item.width, item.height, item.font_size];
    if numbers.iter().any(|value| !value.is_finite()) {
        return Err(PdfExtractionError::ItemTranslationFailed(
            "Native PDF text item has invalid numeric metadata.",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(page_index: usize, text: &str, x: f64, y: f64) -> PositionedTextItem {
        PositionedTextItem {
            source_index: 0,
            source_method: SourceMethod::EmbeddedText,
            page_index,
            text: text.to_owned(),
            bounds: PositionedTextBounds {
                x,
                y,
                width: text.trim_end().chars().count() as f64 * 4.0,
                height: 12.0,
            },
            font: PositionedTextFont {
                name: "OCR".to_owned(),
                size: 12.0,
            },
            style: PositionedTextStyle::default(),
        }
    }

    /// A typed line at a 7.2 pt pitch, one word per item, as an OCR layer stores it.
    fn typed_line(page_index: usize, line: &str, x: f64, y: f64) -> Vec<PositionedTextItem> {
        let mut items = Vec::new();
        let mut at = x;
        for part in line.split_inclusive(' ') {
            items.push(word(page_index, part, at, y));
            at += part.chars().count() as f64 * 7.2;
        }
        items
    }

    #[test]
    fn ocr_words_are_sized_from_the_page_pitch() {
        let mut items = typed_line(
            0,
            "Camera tracks down a snow-covered New York City street. ",
            -436.0,
            693.0,
        );
        items.extend(typed_line(0, "We hold on a typical Brownstone. ", -436.0, 681.0));
        fit_monospace_widths(&mut items, 0);
        for pair in items.windows(2).filter(|pair| pair[0].bounds.y == pair[1].bounds.y) {
            let gap = pair[1].bounds.x - (pair[0].bounds.x + pair[0].bounds.width);
            assert!((gap - 7.2).abs() < 0.01, "gap after {:?} was {gap}", pair[0].text);
        }
    }

    #[test]
    fn a_page_with_too_few_words_keeps_its_widths() {
        let mut items = typed_line(0, "CUT TO ", 300.0, 100.0);
        fit_monospace_widths(&mut items, 0);
        assert_eq!(items[0].bounds.width, 12.0);
    }

    #[test]
    fn other_pages_are_left_alone() {
        let mut items = typed_line(
            1,
            "Camera tracks down a snow-covered New York City street. ",
            0.0,
            693.0,
        );
        fit_monospace_widths(&mut items, 0);
        assert_eq!(items[0].bounds.width, 24.0);
    }
}

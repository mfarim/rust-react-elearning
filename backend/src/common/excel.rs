//! Reading the first sheet of an uploaded .xlsx / .xls file, with cells formatted the way
//! Excel shows them (so `12345` stays `12345`, not `12345.0`).

use std::io::Cursor;

use calamine::{Data, Reader, open_workbook_auto_from_rs};

pub struct Sheet {
    range: calamine::Range<Data>,
}

impl Sheet {
    pub fn open(bytes: &[u8]) -> anyhow::Result<Sheet> {
        let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))?;
        let range = workbook
            .worksheet_range_at(0)
            .ok_or_else(|| anyhow::anyhow!("The workbook has no sheets"))??;
        Ok(Sheet { range })
    }

    /// 0-based index of the last row, 0 for an empty sheet.
    pub fn last_row_num(&self) -> u32 {
        self.range.end().map(|(row, _)| row).unwrap_or(0)
    }

    /// True when the row has no cells at all.
    pub fn row_is_missing(&self, row: u32) -> bool {
        let Some((start, _)) = self.range.start() else {
            return true;
        };
        let Some((end, end_col)) = self.range.end() else {
            return true;
        };
        if row < start || row > end {
            return true;
        }
        (0..=end_col).all(|c| matches!(self.range.get_value((row, c)), None | Some(Data::Empty)))
    }

    /// The cell's displayed text, empty for blank cells.
    pub fn text(&self, row: u32, col: u32) -> String {
        match self.range.get_value((row, col)) {
            None | Some(Data::Empty) => String::new(),
            Some(Data::String(s)) => s.clone(),
            Some(Data::Int(i)) => i.to_string(),
            Some(Data::Float(f)) => format_number(*f),
            Some(Data::Bool(b)) => {
                if *b {
                    "TRUE".into()
                } else {
                    "FALSE".into()
                }
            }
            Some(Data::DateTime(d)) => format_number(d.as_f64()),
            Some(Data::DateTimeIso(s)) | Some(Data::DurationIso(s)) => s.clone(),
            Some(Data::Error(e)) => format!("{e:?}"),
        }
    }
}

/// Excel's general number format: integers without a decimal point, other values up to 10 decimals.
pub fn format_number(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        let s = format!("{f:.10}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::format_number;

    #[test]
    fn formats_numbers_like_excel() {
        assert_eq!(format_number(12345.0), "12345");
        assert_eq!(format_number(2.5), "2.5");
        assert_eq!(format_number(-3.0), "-3");
    }
}

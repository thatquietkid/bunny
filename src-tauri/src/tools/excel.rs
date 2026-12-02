//! `excel.open` and `excel.write`: drive Microsoft Excel through COM.
//!
//! Island never sends keystrokes to Excel. It talks to the Excel object model
//! on a dedicated COM thread, writes plain text and numbers, then reads every
//! written cell back. If Excel does not keep a value, the tool fails. A
//! reported success therefore means the sheet really changed.
//!
//! The text is parsed before any COM call starts, so a bad cell address, a
//! formula or an oversized table never opens or changes a workbook.

use crate::tools::{preview, ToolError, ToolResult};

/// Limits keep one command small enough that Excel answers quickly.
const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 50;
const MAX_CELLS: usize = 2_000;
const MAX_TEXT_CHARS: usize = 40_000;
const MAX_SHEET_NAME_CHARS: usize = 31;

/// Excel's own worksheet limits.
const EXCEL_MAX_ROW: u32 = 1_048_576;
const EXCEL_MAX_COLUMN: u32 = 16_384;

/// A value Island is allowed to put in a cell.
#[derive(Debug, Clone, PartialEq)]
enum CellValue {
    Text(String),
    Number(f64),
}

impl CellValue {
    #[cfg(windows)]
    fn matches(&self, actual: &platform::OwnedValue) -> bool {
        match self {
            CellValue::Text(expected) => actual.as_string().as_deref() == Some(expected.as_str()),
            CellValue::Number(expected) => actual
                .as_number()
                .map(|number| close(*expected, number))
                .or_else(|| {
                    // A column formatted as Text returns its value as a string.
                    actual
                        .as_string()
                        .and_then(|text| text.trim().parse::<f64>().ok())
                        .map(|number| close(*expected, number))
                })
                .unwrap_or(false),
        }
    }
}

#[cfg(windows)]
fn close(a: f64, b: f64) -> bool {
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= 1e-9 * scale
}

/// A checked write ready to run. Building one cannot change any file.
#[derive(Debug, Clone, PartialEq)]
struct WritePlan {
    rows: Vec<Vec<String>>,
    /// Top-left cell as (row, column), both 1-based.
    start: (u32, u32),
    /// Bottom-right cell, both 1-based.
    end: (u32, u32),
    sheet: Option<String>,
    /// Number of non-empty cells that will be written.
    cells: usize,
}

impl WritePlan {
    fn new(
        text: &str,
        start_cell: Option<&str>,
        sheet: Option<&str>,
    ) -> Result<Self, ToolError> {
        if text.trim().is_empty() {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: "must not be empty".to_string(),
            });
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: format!("must be at most {MAX_TEXT_CHARS} characters"),
            });
        }
        let start = match start_cell.map(str::trim).filter(|value| !value.is_empty()) {
            Some(cell) => parse_cell(cell)?,
            None => (1, 1),
        };
        let sheet = sheet
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(validate_sheet_name)
            .transpose()?;
        let rows = parse_rows(text)?;

        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        // Validate every cell before any COM call. A formula or a bad address
        // must fail here, not halfway through a workbook edit.
        let mut cells = 0usize;
        for (row_index, row) in rows.iter().enumerate() {
            let row_number = start.0 + row_index as u32;
            for (column_index, raw) in row.iter().enumerate() {
                let address = cell_name(row_number, start.1 + column_index as u32);
                if cell_value(raw, &address)?.is_some() {
                    cells += 1;
                }
            }
        }
        if cells == 0 {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: "must contain at least one value".to_string(),
            });
        }
        if cells > MAX_CELLS {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: format!("must have at most {MAX_CELLS} values"),
            });
        }
        let end_row = start
            .0
            .checked_add(rows.len() as u32 - 1)
            .filter(|row| *row <= EXCEL_MAX_ROW)
            .ok_or_else(|| ToolError::InvalidArgs {
                field: "start_cell",
                reason: format!("the data would go past row {EXCEL_MAX_ROW}"),
            })?;
        let end_column = start
            .1
            .checked_add(columns as u32 - 1)
            .filter(|column| *column <= EXCEL_MAX_COLUMN)
            .ok_or_else(|| ToolError::InvalidArgs {
                field: "start_cell",
                reason: format!("the data would go past column {EXCEL_MAX_COLUMN}"),
            })?;

        Ok(Self {
            rows,
            start,
            end: (end_row, end_column),
            sheet,
            cells,
        })
    }

    fn range(&self) -> String {
        range_name(self.start, self.end)
    }
}

/// Split tab-separated text into rows. Leading and trailing blank rows are
/// dropped, because dictation often adds a line break at the end.
fn parse_rows(text: &str) -> Result<Vec<Vec<String>>, ToolError> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut rows: Vec<Vec<String>> = normalized
        .lines()
        .map(|line| {
            line.split('\t')
                .map(|cell| cell.trim_end().to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    for row in &mut rows {
        while row.last().map(|cell| cell.trim().is_empty()).unwrap_or(false) {
            row.pop();
        }
    }
    while rows.first().map(Vec::is_empty).unwrap_or(false) {
        rows.remove(0);
    }
    while rows.last().map(Vec::is_empty).unwrap_or(false) {
        rows.pop();
    }
    if rows.is_empty() {
        return Err(ToolError::InvalidArgs {
            field: "text",
            reason: "must contain at least one row with a value".to_string(),
        });
    }
    if rows.len() > MAX_ROWS {
        return Err(ToolError::InvalidArgs {
            field: "text",
            reason: format!("must have at most {MAX_ROWS} rows"),
        });
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns > MAX_COLUMNS {
        return Err(ToolError::InvalidArgs {
            field: "text",
            reason: format!("must have at most {MAX_COLUMNS} columns"),
        });
    }
    Ok(rows)
}

/// Read one cell, rejecting anything Excel would treat as a formula.
///
/// `Ok(None)` means the cell is blank and is not written. A leading apostrophe
/// is Excel's "this is text" marker; Island strips it and stores plain text.
fn cell_value(raw: &str, address: &str) -> Result<Option<CellValue>, ToolError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(text) = raw.strip_prefix('\'') {
        let text = text.trim_end();
        if text.is_empty() {
            return Ok(None);
        }
        return Ok(Some(CellValue::Text(text.to_string())));
    }
    if raw.starts_with('=') || raw.starts_with('@') {
        return Err(formula_error(raw, address));
    }
    if let Some(number) = parse_number(raw) {
        return Ok(Some(CellValue::Number(number)));
    }
    if raw.starts_with('+') || raw.starts_with('-') {
        return Err(formula_error(raw, address));
    }
    Ok(Some(CellValue::Text(raw.to_string())))
}

fn parse_number(raw: &str) -> Option<f64> {
    let number: f64 = raw.parse().ok()?;
    if !number.is_finite() {
        return None;
    }
    // "007" and "00.5" stay text, so postcodes and IDs keep their zeros.
    let unsigned = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    let leading_zero = unsigned.len() > 1
        && unsigned.as_bytes()[0] == b'0'
        && unsigned.as_bytes()[1].is_ascii_digit();
    if leading_zero {
        None
    } else {
        Some(number)
    }
}

fn formula_error(raw: &str, address: &str) -> ToolError {
    ToolError::InvalidArgs {
        field: "text",
        reason: format!(
            "cell {address} (\"{}\") looks like a formula; Island writes plain text and numbers only",
            preview(raw, 30)
        ),
    }
}

/// Parse an A1 cell reference into 1-based (row, column).
fn parse_cell(raw: &str) -> Result<(u32, u32), ToolError> {
    let text = raw.trim();
    let letters_len = text.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let (letters, digits) = text.split_at(letters_len);
    let valid = !letters.is_empty()
        && letters.len() <= 3
        && !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit());
    if !valid {
        return Err(invalid_cell(raw));
    }
    let mut column = 0u32;
    for letter in letters.chars() {
        column = column * 26 + (letter.to_ascii_uppercase() as u32 - 'A' as u32 + 1);
    }
    let row: u32 = digits.parse().map_err(|_| invalid_cell(raw))?;
    if row == 0 || row > EXCEL_MAX_ROW || column == 0 || column > EXCEL_MAX_COLUMN {
        return Err(invalid_cell(raw));
    }
    Ok((row, column))
}

fn invalid_cell(raw: &str) -> ToolError {
    ToolError::InvalidArgs {
        field: "start_cell",
        reason: format!(
            "\"{}\" is not an A1 cell such as A1 or B3",
            preview(raw.trim(), 20)
        ),
    }
}

fn validate_sheet_name(raw: &str) -> Result<String, ToolError> {
    let name = raw.trim();
    let valid = !name.is_empty()
        && name.chars().count() <= MAX_SHEET_NAME_CHARS
        && !name.chars().any(|c| matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']'))
        && !name.starts_with('\'')
        && !name.ends_with('\'')
        && !name.chars().any(char::is_control);
    if !valid {
        return Err(ToolError::InvalidArgs {
            field: "sheet",
            reason: format!(
                "must be at most {MAX_SHEET_NAME_CHARS} characters and must not contain : \\ / ? * [ ] or start or end with an apostrophe"
            ),
        });
    }
    Ok(name.to_string())
}

fn cell_name(row: u32, column: u32) -> String {
    let mut column = column;
    let mut letters = String::new();
    while column > 0 {
        let index = ((column - 1) % 26) as u8;
        letters.push((b'A' + index) as char);
        column = (column - 1) / 26;
    }
    let letters: String = letters.chars().rev().collect();
    format!("{letters}{row}")
}

fn range_name(start: (u32, u32), end: (u32, u32)) -> String {
    if start == end {
        cell_name(start.0, start.1)
    } else {
        format!(
            "{}:{}",
            cell_name(start.0, start.1),
            cell_name(end.0, end.1)
        )
    }
}

/// A name that must never be a `keyboard.type` target.
pub(crate) fn is_spreadsheet_name(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    normalized.contains("excel")
        || normalized.contains("spreadsheet")
        || normalized.contains("libreofficecalc")
        || normalized.contains("googlesheets")
}

/// `excel.open`: create a workbook, or focus the one that is already open.
pub fn open() -> Result<ToolResult, ToolError> {
    platform::open()
}

/// `excel.write`: put tab-separated text into a sheet and verify every cell.
pub fn write(
    text: &str,
    start_cell: Option<&str>,
    sheet: Option<&str>,
) -> Result<ToolResult, ToolError> {
    let plan = WritePlan::new(text, start_cell, sheet)?;
    platform::write(plan)
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub(super) fn open() -> Result<ToolResult, ToolError> {
        Err(unsupported())
    }

    pub(super) fn write(_plan: WritePlan) -> Result<ToolResult, ToolError> {
        Err(unsupported())
    }

    fn unsupported() -> ToolError {
        ToolError::Excel("Microsoft Excel can only be controlled on Windows".to_string())
    }
}

#[cfg(windows)]
mod platform {
    use std::mem::ManuallyDrop;
    use std::time::Duration;

    use windows::core::{BSTR, GUID, IUnknown, Interface, PCWSTR};
    use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSIDFromProgID, CLSCTX_LOCAL_SERVER,
        COINIT_APARTMENTTHREADED, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
        DISPATCH_PROPERTYPUT, DISPPARAMS, IDispatch,
    };
    use windows::Win32::System::Ole::{GetActiveObject, DISPID_PROPERTYPUT};
    use windows::Win32::System::Variant::{
        VariantClear, VARENUM, VARIANT, VT_BOOL, VT_BSTR, VT_DATE, VT_DISPATCH, VT_I2, VT_I4,
        VT_INT, VT_R4, VT_R8, VT_UI2, VT_UI4,
    };

    use super::*;

    /// Create a new workbook in a visible Excel window, or focus the open one.
    pub(super) fn open() -> Result<ToolResult, ToolError> {
        let (created, sheet, note) = run(|| {
            let excel = ExcelApp::connect()?;
            let sheet = excel
                .active_sheet_name()
                .unwrap_or_else(|| "Sheet1".to_string());
            let note = excel.show()?;
            Ok((excel.created, sheet, note))
        })?;
        let mut display = if created {
            format!("Opened a new workbook in Excel ({})", preview(&sheet, 31))
        } else {
            format!("Focused the open workbook in Excel ({})", preview(&sheet, 31))
        };
        if let Some(note) = note {
            display.push_str(". ");
            display.push_str(&note);
        }
        Ok(ToolResult::success(display, None))
    }

    /// Fill the sheet, then read every written cell back.
    pub(super) fn write(plan: WritePlan) -> Result<ToolResult, ToolError> {
        let summary = run(move || {
            let excel = ExcelApp::connect()?;
            let sheet = excel.sheet(plan.sheet.as_deref())?;
            let sheet_name = get(&sheet, "Name")
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_else(|| "the active sheet".to_string());
            write_cells(&sheet, &plan)?;
            let note = excel.show()?;
            let mut display = format!(
                "Wrote {} cells into {} in Excel ({})",
                plan.cells,
                preview(&sheet_name, 31),
                plan.range()
            );
            if let Some(note) = note {
                display.push_str(". ");
                display.push_str(&note);
            }
            Ok(display)
        })?;
        Ok(ToolResult::success(summary, None))
    }

    // ---- COM lifetime ------------------------------------------------------

    /// Run `work` on its own single-threaded COM apartment. Excel objects never
    /// leave this thread, and the apartment is closed even if `work` panics.
    fn run<T, F>(work: F) -> Result<T, ToolError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, ToolError> + Send + 'static,
    {
        let worker = std::thread::Builder::new()
            .name("island-excel".to_string())
            .spawn(move || {
                let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                if hr.is_err() {
                    return Err(ToolError::Excel(format!(
                        "could not start COM for Excel (0x{:08X})",
                        hr.0 as u32
                    )));
                }
                let _guard = ComGuard;
                work()
            })
            .map_err(|error| {
                ToolError::Excel(format!("could not start the Excel worker: {error}"))
            })?;
        worker
            .join()
            .map_err(|_| ToolError::Excel("the Excel worker stopped unexpectedly".to_string()))?
    }

    struct ComGuard;

    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn excel_clsid() -> Result<GUID, ToolError> {
        let progid: Vec<u16> = "Excel.Application\0".encode_utf16().collect();
        unsafe { CLSIDFromProgID(PCWSTR(progid.as_ptr())) }.map_err(|error| {
            ToolError::Excel(format!(
                "Microsoft Excel is not installed or not registered: {error}"
            ))
        })
    }

    fn running_excel(clsid: &GUID) -> Option<IDispatch> {
        unsafe {
            let mut unknown: Option<IUnknown> = None;
            GetActiveObject(clsid, None, &mut unknown).ok()?;
            unknown?.cast::<IDispatch>().ok()
        }
    }

    fn new_excel(clsid: &GUID) -> Result<IDispatch, ToolError> {
        unsafe { CoCreateInstance(clsid, None::<&IUnknown>, CLSCTX_LOCAL_SERVER) }.map_err(
            |error| ToolError::Excel(format!("could not start Microsoft Excel: {error}")),
        )
    }

    struct ExcelApp {
        app: IDispatch,
        workbook: IDispatch,
        created: bool,
    }

    impl ExcelApp {
        /// Reuse the Excel the user (or `excel.open`) already has open.
        fn connect() -> Result<Self, ToolError> {
            Self::connect_with(true)
        }

        /// Always start a separate Excel instance. Used by the manual smoke
        /// test so it cannot touch a workbook the user has open.
        #[cfg(test)]
        fn connect_fresh() -> Result<Self, ToolError> {
            Self::connect_with(false)
        }

        fn connect_with(reuse: bool) -> Result<Self, ToolError> {
            let clsid = excel_clsid()?;
            let app = if reuse {
                match running_excel(&clsid) {
                    Some(app) => app,
                    None => new_excel(&clsid)?,
                }
            } else {
                new_excel(&clsid)?
            };
            let workbooks = value_dispatch(get(&app, "Workbooks")?, "Workbooks")?;
            let count = get(&workbooks, "Count")
                .ok()
                .and_then(|value| value.as_i32())
                .unwrap_or(0);
            let (workbook, created) = if count > 0 {
                match get(&app, "ActiveWorkbook")
                    .ok()
                    .and_then(|value| value.dispatch())
                {
                    Some(workbook) => (workbook, false),
                    None => (add_workbook(&workbooks)?, true),
                }
            } else {
                (add_workbook(&workbooks)?, true)
            };
            Ok(Self {
                app,
                workbook,
                created,
            })
        }

        fn active_sheet_name(&self) -> Option<String> {
            let sheet = get(&self.workbook, "ActiveSheet")
                .ok()
                .and_then(|value| value.dispatch())?;
            get(&sheet, "Name").ok()?.as_string()
        }

        /// The named sheet, or the active sheet. A missing sheet is created.
        fn sheet(&self, name: Option<&str>) -> Result<IDispatch, ToolError> {
            let Some(name) = name else {
                return value_dispatch(get(&self.workbook, "ActiveSheet")?, "ActiveSheet");
            };
            let worksheets = value_dispatch(get(&self.workbook, "Worksheets")?, "Worksheets")?;
            if let Ok(found) = call(&worksheets, "Item", vec![text_variant(name)]) {
                if let Some(sheet) = found.dispatch() {
                    return Ok(sheet);
                }
            }
            let sheet = value_dispatch(call(&worksheets, "Add", Vec::new())?, "a new sheet")?;
            put(&sheet, "Name", text_variant(name))?;
            Ok(sheet)
        }

        /// Show Excel and bring it to the front. Returns a note when the
        /// window is visible but Windows refused to make it the foreground.
        fn show(&self) -> Result<Option<String>, ToolError> {
            put(&self.app, "Visible", bool_variant(true))?;
            let _ = put(&self.app, "WindowState", i32_variant(-4143)); // xlNormal
            if let Ok(window) = get(&self.app, "ActiveWindow") {
                if let Some(window) = window.dispatch() {
                    let _ = call(&window, "Activate", Vec::new());
                }
            }
            let mut note = None;
            for _ in 0..5 {
                match crate::tools::windowing::focus_exe("excel.exe") {
                    Ok(true) => return Ok(None),
                    Ok(false) => {}
                    Err(error) => {
                        note = Some(error);
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok(Some(note.unwrap_or_else(|| {
                "Windows did not bring Excel to the front".to_string()
            })))
        }
    }

    fn add_workbook(workbooks: &IDispatch) -> Result<IDispatch, ToolError> {
        value_dispatch(call(workbooks, "Add", Vec::new())?, "a new workbook")
    }

    // ---- cells -------------------------------------------------------------

    fn write_cells(sheet: &IDispatch, plan: &WritePlan) -> Result<(), ToolError> {
        let cells = value_dispatch(get(sheet, "Cells")?, "Cells")?;
        let mut written: Vec<((u32, u32), CellValue)> = Vec::with_capacity(plan.cells);
        for (row_index, row) in plan.rows.iter().enumerate() {
            let row_number = plan.start.0 + row_index as u32;
            for (column_index, raw) in row.iter().enumerate() {
                let column_number = plan.start.1 + column_index as u32;
                let address = cell_name(row_number, column_number);
                let Some(value) = cell_value(raw, &address)? else {
                    continue;
                };
                let range = cell_at(&cells, row_number, column_number)?;
                let variant = match &value {
                    CellValue::Text(text) => text_variant(text),
                    CellValue::Number(number) => number_variant(*number),
                };
                put(&range, "Value2", variant)?;
                written.push(((row_number, column_number), value));
            }
        }

        // Excel is the source of truth. Reading back catches a protected sheet,
        // a text-formatted column that rejected a number, and a silent failure.
        for ((row, column), expected) in written {
            let range = cell_at(&cells, row, column)?;
            let actual = get(&range, "Value2")?;
            if !expected.matches(&actual) {
                return Err(ToolError::Excel(format!(
                    "Excel did not keep the value at {}",
                    cell_name(row, column)
                )));
            }
        }
        Ok(())
    }

    fn cell_at(cells: &IDispatch, row: u32, column: u32) -> Result<IDispatch, ToolError> {
        let row = i32::try_from(row).map_err(|_| ToolError::Excel("row is too large".into()))?;
        let column =
            i32::try_from(column).map_err(|_| ToolError::Excel("column is too large".into()))?;
        // DISPPARAMS lists the last argument first: Item(row, column) -> [column, row].
        let value = call(
            cells,
            "Item",
            vec![i32_variant(column), i32_variant(row)],
        )?;
        value_dispatch(value, "a cell")
    }

    // ---- late-bound IDispatch helpers --------------------------------------

    fn get_id(dispatch: &IDispatch, name: &str) -> Result<i32, ToolError> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut id = 0i32;
        unsafe {
            dispatch.GetIDsOfNames(&GUID::from_u128(0), &PCWSTR(wide.as_ptr()), 1, 0, &mut id)
        }
        .map_err(|error| {
            ToolError::Excel(format!("Excel did not recognise '{name}': {error}"))
        })?;
        Ok(id)
    }

    fn get(dispatch: &IDispatch, name: &str) -> Result<OwnedValue, ToolError> {
        let id = get_id(dispatch, name)?;
        invoke(
            dispatch,
            id,
            DISPATCH_PROPERTYGET,
            Vec::new(),
            &format!("could not read '{name}'"),
        )
    }

    fn call(
        dispatch: &IDispatch,
        name: &str,
        args: Vec<VARIANT>,
    ) -> Result<OwnedValue, ToolError> {
        let id = get_id(dispatch, name)?;
        invoke(
            dispatch,
            id,
            DISPATCH_METHOD | DISPATCH_PROPERTYGET,
            args,
            &format!("could not call '{name}'"),
        )
    }

    fn put(dispatch: &IDispatch, name: &str, value: VARIANT) -> Result<(), ToolError> {
        let id = get_id(dispatch, name)?;
        let mut args = [value];
        let mut named = [DISPID_PROPERTYPUT];
        let params = DISPPARAMS {
            rgvarg: args.as_mut_ptr(),
            rgdispidNamedArgs: named.as_mut_ptr(),
            cArgs: 1,
            cNamedArgs: 1,
        };
        let mut result = VARIANT::default();
        let outcome = unsafe {
            dispatch.Invoke(
                id,
                &GUID::from_u128(0),
                0,
                DISPATCH_PROPERTYPUT,
                &params,
                Some(std::ptr::addr_of_mut!(result)),
                None,
                None,
            )
        };
        unsafe {
            let _ = VariantClear(&mut args[0]);
            let _ = VariantClear(&mut result);
        }
        outcome.map_err(|error| {
            ToolError::Excel(format!("could not set '{name}': {error}"))
        })
    }

    fn invoke(
        dispatch: &IDispatch,
        id: i32,
        flags: DISPATCH_FLAGS,
        mut args: Vec<VARIANT>,
        what: &str,
    ) -> Result<OwnedValue, ToolError> {
        let params = DISPPARAMS {
            rgvarg: args.as_mut_ptr(),
            rgdispidNamedArgs: std::ptr::null_mut(),
            cArgs: args.len() as u32,
            cNamedArgs: 0,
        };
        let mut result = VARIANT::default();
        let outcome = unsafe {
            dispatch.Invoke(
                id,
                &GUID::from_u128(0),
                0,
                flags,
                &params,
                Some(std::ptr::addr_of_mut!(result)),
                None,
                None,
            )
        };
        for argument in &mut args {
            unsafe {
                let _ = VariantClear(argument);
            }
        }
        match outcome {
            Ok(()) => Ok(OwnedValue(result)),
            Err(error) => {
                unsafe {
                    let _ = VariantClear(&mut result);
                }
                Err(ToolError::Excel(format!("{what}: {error}")))
            }
        }
    }

    fn value_dispatch(value: OwnedValue, what: &str) -> Result<IDispatch, ToolError> {
        value
            .dispatch()
            .ok_or_else(|| ToolError::Excel(format!("Excel did not return {what}")))
    }

    // ---- variants ----------------------------------------------------------

    /// Owns a VARIANT and releases any string or object it holds.
    pub(super) struct OwnedValue(VARIANT);

    impl Drop for OwnedValue {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    impl OwnedValue {
        fn vt(&self) -> VARENUM {
            unsafe { self.0.Anonymous.Anonymous.vt }
        }

        fn dispatch(&self) -> Option<IDispatch> {
            if self.vt() != VT_DISPATCH {
                return None;
            }
            unsafe {
                let value = &*self.0.Anonymous.Anonymous.Anonymous.pdispVal;
                value.clone()
            }
        }

        pub(super) fn as_string(&self) -> Option<String> {
            if self.vt() != VT_BSTR {
                return None;
            }
            unsafe {
                let value = &*self.0.Anonymous.Anonymous.Anonymous.bstrVal;
                Some(value.to_string())
            }
        }

        pub(super) fn as_number(&self) -> Option<f64> {
            unsafe {
                match self.vt() {
                    VT_I2 => Some(self.0.Anonymous.Anonymous.Anonymous.iVal as f64),
                    VT_I4 => Some(self.0.Anonymous.Anonymous.Anonymous.lVal as f64),
                    VT_INT => Some(self.0.Anonymous.Anonymous.Anonymous.intVal as f64),
                    VT_UI2 => Some(self.0.Anonymous.Anonymous.Anonymous.uiVal as f64),
                    VT_UI4 => Some(self.0.Anonymous.Anonymous.Anonymous.ulVal as f64),
                    VT_R4 => Some(self.0.Anonymous.Anonymous.Anonymous.fltVal as f64),
                    VT_R8 | VT_DATE => Some(self.0.Anonymous.Anonymous.Anonymous.dblVal),
                    _ => None,
                }
            }
        }

        fn as_i32(&self) -> Option<i32> {
            unsafe {
                match self.vt() {
                    VT_I2 => Some(self.0.Anonymous.Anonymous.Anonymous.iVal as i32),
                    VT_I4 => Some(self.0.Anonymous.Anonymous.Anonymous.lVal),
                    VT_INT => Some(self.0.Anonymous.Anonymous.Anonymous.intVal),
                    VT_UI2 => Some(self.0.Anonymous.Anonymous.Anonymous.uiVal as i32),
                    VT_UI4 => i32::try_from(self.0.Anonymous.Anonymous.Anonymous.ulVal).ok(),
                    VT_R8 => {
                        let number = self.0.Anonymous.Anonymous.Anonymous.dblVal;
                        if number.fract() == 0.0
                            && number >= i32::MIN as f64
                            && number <= i32::MAX as f64
                        {
                            Some(number as i32)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
        }
    }

    fn text_variant(text: &str) -> VARIANT {
        let mut value = VARIANT::default();
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.vt = VT_BSTR;
            inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(text));
        }
        value
    }

    fn number_variant(number: f64) -> VARIANT {
        let mut value = VARIANT::default();
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.vt = VT_R8;
            inner.Anonymous.dblVal = number;
        }
        value
    }

    fn i32_variant(number: i32) -> VARIANT {
        let mut value = VARIANT::default();
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = number;
        }
        value
    }

    fn bool_variant(flag: bool) -> VARIANT {
        let mut value = VARIANT::default();
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.vt = VT_BOOL;
            inner.Anonymous.boolVal = if flag {
                VARIANT_TRUE
            } else {
                VARIANT_FALSE
            };
        }
        value
    }

    // ---- tests that need a real Excel -------------------------------------

    #[test]
    #[ignore = "needs Microsoft Excel; run with --ignored"]
    fn smoke_writes_reads_back_and_quits_its_own_instance() {
        let plan = WritePlan::new(
            "item\tqty\npens\t3\npaper\t12",
            Some("B2"),
            Some("Island Test"),
        )
        .expect("the plan is valid");
        let summary = run(move || {
            let excel = ExcelApp::connect_fresh()?;
            let sheet = excel.sheet(plan.sheet.as_deref())?;
            write_cells(&sheet, &plan)?;
            let cells = value_dispatch(get(&sheet, "Cells")?, "Cells")?;
            let first = cell_at(&cells, 2, 2)?;
            assert_eq!(get(&first, "Value2")?.as_string().as_deref(), Some("item"));
            let number = cell_at(&cells, 3, 3)?;
            assert_eq!(get(&number, "Value2")?.as_number(), Some(3.0));
            // Close only the instance this test started. SaveChanges = false.
            let _ = call(&excel.workbook, "Close", vec![bool_variant(false)]);
            let _ = call(&excel.app, "Quit", Vec::new());
            Ok(format!("wrote {} cells into {}", plan.cells, plan.range()))
        })
        .expect("Excel accepted the write");
        assert!(summary.contains("6 cells"), "{summary}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a1_references_are_parsed_and_checked() {
        assert_eq!(parse_cell("A1").unwrap(), (1, 1));
        assert_eq!(parse_cell("b3").unwrap(), (3, 2));
        assert_eq!(parse_cell(" Z10 ").unwrap(), (10, 26));
        assert_eq!(parse_cell("AA1").unwrap(), (1, 27));
        assert_eq!(parse_cell("XFD1048576").unwrap(), (1_048_576, 16_384));
        for bad in ["", "1", "A", "A0", "1A", "A1B", "$A$1", "AAAA1", "XFE1", "A1048577"] {
            let error = parse_cell(bad).unwrap_err();
            assert_eq!(error.kind(), "invalid_args", "{bad}");
        }
    }

    #[test]
    fn range_names_use_spreadsheet_notation() {
        assert_eq!(cell_name(1, 1), "A1");
        assert_eq!(cell_name(2, 27), "AA2");
        assert_eq!(range_name((1, 1), (1, 1)), "A1");
        assert_eq!(range_name((2, 2), (4, 3)), "B2:C4");
    }

    #[test]
    fn tabs_make_columns_and_newlines_make_rows() {
        let rows = parse_rows("name\tqty\r\npens\t3\n").unwrap();
        assert_eq!(
            rows,
            vec![
                vec!["name".to_string(), "qty".to_string()],
                vec!["pens".to_string(), "3".to_string()]
            ]
        );
    }

    #[test]
    fn blank_edges_are_dropped_but_inner_rows_are_kept() {
        let rows = parse_rows("\n\na\tb\n\nc\td\n\n").unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], vec!["a".to_string(), "b".to_string()]);
        assert!(rows[1].is_empty());
        assert_eq!(rows[2], vec!["c".to_string(), "d".to_string()]);
    }

    #[test]
    fn empty_text_is_rejected() {
        for text in ["", "   ", "\n\n", "\t\t"] {
            let error = WritePlan::new(text, None, None).unwrap_err();
            assert_eq!(error.kind(), "invalid_args", "{text:?}");
        }
    }

    #[test]
    fn formulas_and_formula_like_text_are_rejected() {
        for text in ["=SUM(A1:A2)", " =1+1", "@SUM(A1)", "+not a number", "-not a number"] {
            let error = WritePlan::new(text, None, None).unwrap_err();
            assert_eq!(error.kind(), "invalid_args", "{text:?}");
            assert!(error.to_string().contains("formula"), "{error}");
        }
    }

    #[test]
    fn plain_numbers_stay_numbers_and_leading_zeros_stay_text() {
        assert_eq!(cell_value("42", "A1").unwrap(), Some(CellValue::Number(42.0)));
        assert_eq!(cell_value("-3.5", "A1").unwrap(), Some(CellValue::Number(-3.5)));
        assert_eq!(cell_value("+7", "A1").unwrap(), Some(CellValue::Number(7.0)));
        assert_eq!(
            cell_value("007", "A1").unwrap(),
            Some(CellValue::Text("007".to_string()))
        );
        assert_eq!(
            cell_value("007 Bond", "A1").unwrap(),
            Some(CellValue::Text("007 Bond".to_string()))
        );
        assert_eq!(
            cell_value("'=not a formula", "A1").unwrap(),
            Some(CellValue::Text("=not a formula".to_string()))
        );
        assert_eq!(cell_value("   ", "A1").unwrap(), None);
    }

    #[test]
    fn a_plan_knows_its_range_and_cell_count() {
        let plan = WritePlan::new("a\tb\t\nc\td", Some("B2"), None).unwrap();
        assert_eq!(plan.cells, 4);
        assert_eq!(plan.start, (2, 2));
        assert_eq!(plan.end, (3, 3));
        assert_eq!(plan.range(), "B2:C3");
    }

    #[test]
    fn a_start_cell_that_would_run_past_the_sheet_is_rejected() {
        let error = WritePlan::new("a\nb", Some("XFD1048576"), None).unwrap_err();
        assert_eq!(error.kind(), "invalid_args");
        let error = WritePlan::new("a\tb", Some("XFD1"), None).unwrap_err();
        assert_eq!(error.kind(), "invalid_args");
    }

    #[test]
    fn oversized_tables_are_rejected_before_excel_starts() {
        let wide = vec!["x"; MAX_COLUMNS + 1].join("\t");
        assert_eq!(
            WritePlan::new(&wide, None, None).unwrap_err().kind(),
            "invalid_args"
        );
        let tall = vec!["x"; MAX_ROWS + 1].join("\n");
        assert_eq!(
            WritePlan::new(&tall, None, None).unwrap_err().kind(),
            "invalid_args"
        );
        let huge = "x".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(
            WritePlan::new(&huge, None, None).unwrap_err().kind(),
            "invalid_args"
        );
    }

    #[test]
    fn sheet_names_are_checked() {
        assert_eq!(validate_sheet_name(" Sales ").unwrap(), "Sales");
        assert_eq!(validate_sheet_name("2026 Q1").unwrap(), "2026 Q1");
        for bad in ["", "a/b", "a:b", "a?b", "a*b", "a[b", "a]b", "'a", "a'", "a\nb"] {
            assert_eq!(
                validate_sheet_name(bad).unwrap_err().kind(),
                "invalid_args",
                "{bad:?}"
            );
        }
        assert!(validate_sheet_name(&"x".repeat(MAX_SHEET_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn spreadsheet_names_are_recognised() {
        for name in ["Excel", "Microsoft Excel", "excel.exe", "libreoffice calc", "Google Sheets"] {
            assert!(is_spreadsheet_name(name), "{name}");
        }
        for name in ["notepad", "chrome", "calculator", "word"] {
            assert!(!is_spreadsheet_name(name), "{name}");
        }
    }
}

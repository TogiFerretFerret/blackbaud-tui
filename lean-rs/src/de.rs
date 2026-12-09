use crate::error::{Error, Result};
use crate::util::{
    is_number_str, is_valid_key, is_valid_key_path, unescape_cell, unescape_scalar,
};
use indexmap::{IndexMap, IndexSet};
use serde::de::{self, Deserialize, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use std::borrow::Cow;

pub fn from_str<'a, T: Deserialize<'a>>(s: &'a str) -> Result<T> {
    let mut de = Deserializer::from_str(s)?;
    let value = T::deserialize(&mut de)?;
    de.finish()?;
    Ok(value)
}

#[derive(Debug, Clone)]
enum ParsedVal<'de> {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(Cow<'de, str>),
    Array(Vec<ParsedVal<'de>>),
    Object(IndexMap<Cow<'de, str>, ParsedVal<'de>>),
}

struct Line<'de> {
    indent: usize,
    content: &'de str,
}

struct Parser<'de> {
    lines: Vec<Line<'de>>,
    i: usize,
}

impl<'de> Parser<'de> {
    fn new(input: &'de str) -> Self {
        let lines = input
            .split('\n')
            .map(|raw| {
                let raw = raw.strip_suffix('\r').unwrap_or(raw);
                let trimmed = raw.trim_start();
                Line {
                    indent: raw.len() - trimmed.len(),
                    content: trimmed,
                }
            })
            .collect();
        Self { lines, i: 0 }
    }

    #[inline]
    fn skip_empty(&mut self) {
        while self.i < self.lines.len() && self.lines[self.i].content.is_empty() {
            self.i += 1;
        }
    }

    fn skip_trailing(&mut self) -> Result<()> {
        while self.i < self.lines.len() {
            if !self.lines[self.i].content.is_empty() {
                return Err(Error::parse_err(
                    self.i,
                    self.lines[self.i].content,
                    "Unexpected trailing content",
                ));
            }
            self.i += 1;
        }
        Ok(())
    }

    fn has_indented_data_row(&self, count: usize, min_indent: usize) -> bool {
        if count == 0 {
            return false;
        }
        let mut peek = self.i + 1;
        while peek < self.lines.len() && self.lines[peek].content.is_empty() {
            peek += 1;
        }
        peek < self.lines.len() && self.lines[peek].indent >= min_indent
    }

    fn parse_document(&mut self) -> Result<ParsedVal<'de>> {
        self.skip_empty();
        if self.i >= self.lines.len() {
            return Err(Error::parse_err(0, "", "Empty LEAN document"));
        }

        let first = self.lines[self.i].content.trim_end();

        if first == "{}" {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(ParsedVal::Object(IndexMap::new()));
        }
        if first == "T" {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(ParsedVal::Bool(true));
        }
        if first == "F" {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(ParsedVal::Bool(false));
        }
        if first == "_" {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(ParsedVal::Null);
        }
        if first.len() >= 2 && first.starts_with('"') && first.ends_with('"') {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(ParsedVal::Str(unescape_scalar(&first[1..first.len() - 1])));
        }
        if !first.is_empty() && !first.contains(':') && !first.contains('[') && is_number_str(first)
        {
            self.i += 1;
            self.skip_trailing()?;
            return Ok(parse_number_token(first));
        }
        if first.starts_with('[') {
            let arr = self.parse_root_array()?;
            self.skip_trailing()?;
            return Ok(ParsedVal::Array(arr));
        }

        let mut root = IndexMap::new();
        self.parse_block(0, &mut root)?;
        self.skip_trailing()?;
        Ok(ParsedVal::Object(root))
    }

    fn parse_root_array(&mut self) -> Result<Vec<ParsedVal<'de>>> {
        let line_idx = self.i;
        let line = self.lines[line_idx].content.trim_end();

        if let Some((prefix, count, rest)) = parse_array_header(line, false) {
            if prefix.is_empty() {
                if count == 0 && rest.trim().is_empty() {
                    self.i += 1;
                    return Ok(Vec::new());
                }
                if let Some((fields, semi_tab)) = parse_tabular_fields(rest) {
                    if self.has_indented_data_row(count, 2) {
                        self.i += 1;
                        return self.parse_tabular_rows(count, &fields, 2, line, semi_tab);
                    }
                }
                if count > 0 && rest.trim().is_empty() {
                    self.i += 1;
                    return self.parse_list_items(0, count);
                }
                if !rest.is_empty() {
                    let values = parse_tab_row(rest, line_idx)?;
                    if values.len() != count {
                        return Err(Error::parse_err(
                            line_idx,
                            line,
                            format!(
                                "Array count mismatch (declared {}, got {})",
                                count,
                                values.len()
                            ),
                        ));
                    }
                    self.i += 1;
                    return Ok(values);
                }
            }
        }

        Err(Error::parse_err(
            line_idx,
            line,
            "Unrecognized root array syntax",
        ))
    }

    fn parse_tabular_rows(
        &mut self,
        count: usize,
        fields: &[&'de str],
        min_indent: usize,
        header_content: &'de str,
        semi_tabular: bool,
    ) -> Result<Vec<ParsedVal<'de>>> {
        let mut seen = IndexSet::with_capacity(fields.len());
        for &f in fields {
            if !seen.insert(f) {
                return Err(Error::parse_err(
                    self.i - 1,
                    header_content,
                    format!("Duplicate field \"{}\"", f),
                ));
            }
        }

        let mut rows = Vec::with_capacity(count);
        while rows.len() < count && self.i < self.lines.len() {
            let line = &self.lines[self.i];
            if line.content.is_empty() {
                self.i += 1;
                continue;
            }
            if line.indent < min_indent {
                break;
            }

            let trimmed = line.content.trim_end();
            if semi_tabular {
                let cells = split_tab_cells(trimmed, self.i)?;
                if cells.len() < fields.len() {
                    return Err(Error::parse_err(
                        self.i,
                        trimmed,
                        format!(
                            "Row field count mismatch (expected at least {}, got {})",
                            fields.len(),
                            cells.len()
                        ),
                    ));
                }
                let mut obj = IndexMap::with_capacity(cells.len());
                for (idx, &f) in fields.iter().enumerate() {
                    obj.insert(Cow::Borrowed(f), parse_cell_value(cells[idx]));
                }
                for cell in &cells[fields.len()..] {
                    let (key, raw_val) = cell.split_once(':').ok_or_else(|| {
                        Error::parse_err(
                            self.i,
                            trimmed,
                            format!(
                                "Semi-tabular extra cell missing key:value format: \"{}\"",
                                cell
                            ),
                        )
                    })?;
                    set_key_or_throw(
                        &mut obj,
                        Cow::Borrowed(key),
                        parse_cell_value(raw_val),
                        self.i,
                        trimmed,
                    )?;
                }
                rows.push(ParsedVal::Object(obj));
            } else {
                let values = parse_tab_row(trimmed, self.i)?;
                if values.len() != fields.len() {
                    return Err(Error::parse_err(
                        self.i,
                        trimmed,
                        format!(
                            "Row field count mismatch (expected {}, got {})",
                            fields.len(),
                            values.len()
                        ),
                    ));
                }
                let mut obj = IndexMap::with_capacity(fields.len());
                for (idx, &f) in fields.iter().enumerate() {
                    obj.insert(Cow::Borrowed(f), values[idx].clone());
                }
                rows.push(ParsedVal::Object(obj));
            }
            self.i += 1;
        }

        if rows.len() != count {
            return Err(Error::parse_err(
                self.i - 1,
                header_content,
                format!("Row count mismatch (declared {}, got {})", count, rows.len()),
            ));
        }
        Ok(rows)
    }

    fn parse_list_items(
        &mut self,
        base_indent: usize,
        count: usize,
    ) -> Result<Vec<ParsedVal<'de>>> {
        let mut arr = Vec::with_capacity(count);
        let item_indent = base_indent + 2;

        while arr.len() < count && self.i < self.lines.len() {
            let line = &self.lines[self.i];
            if line.content.is_empty() {
                self.i += 1;
                continue;
            }
            if line.indent < item_indent {
                break;
            }
            let ind = line.indent;
            let content = line.content;

            let after_dash = match content.strip_prefix('-') {
                Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
                _ => {
                    return Err(Error::parse_err(
                        self.i,
                        content,
                        "Unrecognized list item",
                    ))
                }
            };

            if after_dash.trim() == "{}" {
                arr.push(ParsedVal::Object(IndexMap::new()));
                self.i += 1;
                continue;
            }

            if let Some((prefix, cnt, rest)) = parse_array_header(after_dash, false) {
                if prefix.is_empty() {
                    if cnt == 0 && rest.trim().is_empty() {
                        arr.push(ParsedVal::Array(Vec::new()));
                        self.i += 1;
                        continue;
                    }
                    if let Some((fields, semi_tab)) = parse_tabular_fields(rest) {
                        if self.has_indented_data_row(cnt, ind + 2) {
                            self.i += 1;
                            let rows = self.parse_tabular_rows(
                                cnt,
                                &fields,
                                ind + 2,
                                content,
                                semi_tab,
                            )?;
                            arr.push(ParsedVal::Array(rows));
                            continue;
                        }
                    }
                    if cnt > 0 && rest.trim().is_empty() {
                        self.i += 1;
                        let sub = self.parse_list_items(ind, cnt)?;
                        arr.push(ParsedVal::Array(sub));
                        continue;
                    }
                    let values = parse_tab_row(rest, self.i)?;
                    if values.len() != cnt {
                        return Err(Error::parse_err(self.i, content, "Array count mismatch"));
                    }
                    arr.push(ParsedVal::Array(values));
                    self.i += 1;
                    continue;
                }
            }

            let is_obj_item = if let Some((prefix, _, _)) = parse_array_header(after_dash, false) {
                !prefix.is_empty()
            } else if let Some((k, _)) = after_dash.split_once(':') {
                is_valid_key(k)
            } else {
                false
            };

            if is_obj_item {
                let obj = self.parse_list_item_object(ind, item_indent)?;
                arr.push(ParsedVal::Object(obj));
                continue;
            }

            if !after_dash.is_empty() {
                arr.push(parse_scalar_value(after_dash));
                self.i += 1;
                continue;
            }

            return Err(Error::parse_err(self.i, content, "Unrecognized list item"));
        }

        if arr.len() != count {
            return Err(Error::parse_err(
                self.i - 1,
                "",
                format!("List count mismatch (declared {}, got {})", count, arr.len()),
            ));
        }
        Ok(arr)
    }

    fn parse_list_item_object(
        &mut self,
        line_ind: usize,
        parent_item_indent: usize,
    ) -> Result<IndexMap<Cow<'de, str>, ParsedVal<'de>>> {
        let mut obj = IndexMap::new();
        let first_line_idx = self.i;
        let content = self.lines[first_line_idx].content;

        let after_dash = content
            .strip_prefix('-')
            .map(|s| s.trim_start())
            .unwrap_or("");

        if let Some((key, cnt, rest)) = parse_array_header(after_dash, false) {
            if !key.is_empty() {
                if let Some((fields, semi_tab)) = parse_tabular_fields(rest) {
                    if self.has_indented_data_row(cnt, line_ind + 4) {
                        self.i += 1;
                        let rows = self.parse_tabular_rows(
                            cnt,
                            &fields,
                            line_ind + 4,
                            content,
                            semi_tab,
                        )?;
                        set_key_or_throw(
                            &mut obj,
                            Cow::Borrowed(key),
                            ParsedVal::Array(rows),
                            first_line_idx,
                            content,
                        )?;
                    } else {
                        let values = parse_tab_row(rest, first_line_idx)?;
                        if values.len() != cnt {
                            return Err(Error::parse_err(
                                first_line_idx,
                                content,
                                "Array count mismatch",
                            ));
                        }
                        set_key_or_throw(
                            &mut obj,
                            Cow::Borrowed(key),
                            ParsedVal::Array(values),
                            first_line_idx,
                            content,
                        )?;
                        self.i += 1;
                    }
                } else if cnt == 0 && rest.trim().is_empty() {
                    set_key_or_throw(
                        &mut obj,
                        Cow::Borrowed(key),
                        ParsedVal::Array(Vec::new()),
                        first_line_idx,
                        content,
                    )?;
                    self.i += 1;
                } else if cnt > 0 && rest.trim().is_empty() {
                    self.i += 1;
                    let items = self.parse_list_items(line_ind + 2, cnt)?;
                    set_key_or_throw(
                        &mut obj,
                        Cow::Borrowed(key),
                        ParsedVal::Array(items),
                        first_line_idx,
                        content,
                    )?;
                } else {
                    let values = parse_tab_row(rest, first_line_idx)?;
                    if values.len() != cnt {
                        return Err(Error::parse_err(
                            first_line_idx,
                            content,
                            "Array count mismatch",
                        ));
                    }
                    set_key_or_throw(
                        &mut obj,
                        Cow::Borrowed(key),
                        ParsedVal::Array(values),
                        first_line_idx,
                        content,
                    )?;
                    self.i += 1;
                }
            }
        } else if let Some((key, val_part)) = after_dash.split_once(':') {
            if !is_valid_key(key) {
                return Err(Error::parse_err(
                    self.i,
                    content,
                    "Invalid list item object",
                ));
            }
            if val_part.trim() == "{}" {
                set_key_or_throw(
                    &mut obj,
                    Cow::Borrowed(key),
                    ParsedVal::Object(IndexMap::new()),
                    first_line_idx,
                    content,
                )?;
                self.i += 1;
            } else if val_part.trim().is_empty() {
                let mut nested = IndexMap::new();
                self.i += 1;
                self.parse_block(line_ind + 4, &mut nested)?;
                set_key_or_throw(
                    &mut obj,
                    Cow::Borrowed(key),
                    ParsedVal::Object(nested),
                    first_line_idx,
                    content,
                )?;
            } else {
                set_key_or_throw(
                    &mut obj,
                    Cow::Borrowed(key),
                    parse_scalar_value(val_part),
                    first_line_idx,
                    content,
                )?;
                self.i += 1;
            }
        } else {
            return Err(Error::parse_err(
                self.i,
                content,
                "Invalid list item object",
            ));
        }

        let body_indent = line_ind + 2;
        while self.i < self.lines.len() {
            let line = &self.lines[self.i];
            if line.content.is_empty() {
                self.i += 1;
                continue;
            }
            if line.indent < body_indent {
                break;
            }
            if line.indent == parent_item_indent && line.content.starts_with("- ") {
                break;
            }
            let ind = line.indent;
            let lc = line.content;
            self.parse_line(ind, &mut obj, lc)?;
        }

        Ok(obj)
    }

    fn parse_line(
        &mut self,
        ind: usize,
        target: &mut IndexMap<Cow<'de, str>, ParsedVal<'de>>,
        content: &'de str,
    ) -> Result<()> {
        let line_idx = self.i;

        if let Some((path, count, rest)) = parse_array_header(content, true) {
            if !path.is_empty() {
                if let Some((fields, semi_tab)) = parse_tabular_fields(rest) {
                    if self.has_indented_data_row(count, ind + 2) {
                        self.i += 1;
                        let rows = self.parse_tabular_rows(
                            count,
                            &fields,
                            ind + 2,
                            content,
                            semi_tab,
                        )?;
                        return set_nested_value(
                            target,
                            path,
                            ParsedVal::Array(rows),
                            line_idx,
                            content,
                        );
                    }
                }
                if count == 0 && rest.trim().is_empty() {
                    self.i += 1;
                    return set_nested_value(
                        target,
                        path,
                        ParsedVal::Array(Vec::new()),
                        line_idx,
                        content,
                    );
                }
                if count > 0 && rest.trim().is_empty() {
                    self.i += 1;
                    let items = self.parse_list_items(ind, count)?;
                    return set_nested_value(
                        target,
                        path,
                        ParsedVal::Array(items),
                        line_idx,
                        content,
                    );
                }
                if !rest.is_empty() {
                    let values = parse_tab_row(rest, line_idx)?;
                    if values.len() != count {
                        return Err(Error::parse_err(
                            line_idx,
                            content,
                            format!(
                                "Array count mismatch (declared {}, got {})",
                                count,
                                values.len()
                            ),
                        ));
                    }
                    self.i += 1;
                    return set_nested_value(
                        target,
                        path,
                        ParsedVal::Array(values),
                        line_idx,
                        content,
                    );
                }
            }
        }

        if let Some((path, rest)) = content.split_once(':') {
            if is_valid_key_path(path) {
                if rest.trim() == "{}" {
                    self.i += 1;
                    return set_nested_value(
                        target,
                        path,
                        ParsedVal::Object(IndexMap::new()),
                        line_idx,
                        content,
                    );
                }
                if rest.trim().is_empty() {
                    let mut nested = IndexMap::new();
                    self.i += 1;
                    self.parse_block(ind + 2, &mut nested)?;
                    return set_nested_value(
                        target,
                        path,
                        ParsedVal::Object(nested),
                        line_idx,
                        content,
                    );
                }
                self.i += 1;
                return set_nested_value(
                    target,
                    path,
                    parse_scalar_value(rest),
                    line_idx,
                    content,
                );
            }
        }

        Err(Error::parse_err(
            line_idx,
            content,
            "Unrecognized LEAN syntax",
        ))
    }

    fn parse_block(
        &mut self,
        base_indent: usize,
        target: &mut IndexMap<Cow<'de, str>, ParsedVal<'de>>,
    ) -> Result<()> {
        while self.i < self.lines.len() {
            let line = &self.lines[self.i];
            if line.content.is_empty() {
                self.i += 1;
                continue;
            }
            if line.indent < base_indent {
                break;
            }
            let ind = line.indent;
            let content = line.content;
            self.parse_line(ind, target, content)?;
        }
        Ok(())
    }
}

#[inline]
fn parse_number_token<'de>(s: &'de str) -> ParsedVal<'de> {
    if !s.contains(['.', 'e', 'E']) {
        if s.starts_with('-') {
            if let Ok(i) = s.parse::<i64>() {
                return ParsedVal::Int(i);
            }
        } else if let Ok(u) = s.parse::<u64>() {
            return ParsedVal::UInt(u);
        }
    }
    if let Ok(f) = s.parse::<f64>() {
        ParsedVal::Float(f)
    } else {
        ParsedVal::Str(Cow::Borrowed(s))
    }
}

#[inline]
fn parse_scalar_value<'de>(s: &'de str) -> ParsedVal<'de> {
    let s = s.trim();
    match s {
        "T" => ParsedVal::Bool(true),
        "F" => ParsedVal::Bool(false),
        "_" => ParsedVal::Null,
        "" => ParsedVal::Str(Cow::Borrowed("")),
        _ if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') => {
            ParsedVal::Str(unescape_scalar(&s[1..s.len() - 1]))
        }
        _ if is_number_str(s) => parse_number_token(s),
        _ => ParsedVal::Str(Cow::Borrowed(s)),
    }
}

#[inline]
fn parse_cell_value<'de>(s: &'de str) -> ParsedVal<'de> {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return ParsedVal::Str(unescape_cell(&s[1..s.len() - 1]));
    }
    match s {
        "T" => ParsedVal::Bool(true),
        "F" => ParsedVal::Bool(false),
        "_" => ParsedVal::Null,
        "" => ParsedVal::Str(Cow::Borrowed("")),
        _ if is_number_str(s) => parse_number_token(s),
        _ => ParsedVal::Str(Cow::Borrowed(s)),
    }
}

fn split_tab_cells<'de>(line: &'de str, line_idx: usize) -> Result<Vec<&'de str>> {
    let mut cells = Vec::new();
    let bytes = line.as_bytes();
    let mut start = 0;
    let mut in_quotes = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                i += 1;
            }
        } else if b == b'"' {
            in_quotes = true;
            i += 1;
        } else if b == b'\t' {
            cells.push(&line[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    cells.push(&line[start..]);

    if in_quotes {
        return Err(Error::parse_err(
            line_idx,
            line,
            format!("Unterminated quote in row: \"{}\"", line),
        ));
    }
    Ok(cells)
}

fn parse_tab_row<'de>(line: &'de str, line_idx: usize) -> Result<Vec<ParsedVal<'de>>> {
    Ok(split_tab_cells(line, line_idx)?
        .into_iter()
        .map(parse_cell_value)
        .collect())
}

fn parse_array_header<'de>(s: &'de str, allow_dots_in_key: bool) -> Option<(&'de str, usize, &'de str)> {
    let bracket_open = s.find('[')?;
    let key = &s[..bracket_open];
    if !key.is_empty() {
        let valid = if allow_dots_in_key {
            is_valid_key_path(key)
        } else {
            is_valid_key(key)
        };
        if !valid {
            return None;
        }
    }
    let after_open = &s[bracket_open + 1..];
    let bracket_close = after_open.find("]:")?;
    let count_str = &after_open[..bracket_close];
    if count_str.is_empty() || !count_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count = count_str.parse::<usize>().ok()?;
    let rest = &after_open[bracket_close + 2..];
    Some((key, count, rest))
}

fn parse_tabular_fields<'de>(rest: &'de str) -> Option<(Vec<&'de str>, bool)> {
    let trimmed = rest.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let mut fields: Vec<&'de str> = trimmed.split('\t').collect();
    let mut semi_tabular = false;
    if fields.last() == Some(&"~") {
        semi_tabular = true;
        fields.pop();
    }
    if fields.is_empty() || !fields.iter().all(|f| is_valid_key(f)) {
        return None;
    }
    Some((fields, semi_tabular))
}

fn set_key_or_throw<'de>(
    target: &mut IndexMap<Cow<'de, str>, ParsedVal<'de>>,
    key: Cow<'de, str>,
    value: ParsedVal<'de>,
    line_idx: usize,
    content: &str,
) -> Result<()> {
    if target.contains_key(&key) {
        return Err(Error::parse_err(
            line_idx,
            content,
            format!("Duplicate key \"{}\"", key),
        ));
    }
    target.insert(key, value);
    Ok(())
}

fn set_nested_value<'de>(
    target: &mut IndexMap<Cow<'de, str>, ParsedVal<'de>>,
    path: &'de str,
    value: ParsedVal<'de>,
    line_idx: usize,
    content: &str,
) -> Result<()> {
    let mut parts = path.split('.');
    let first = parts.next().unwrap();
    let mut current = target;
    let mut pending_key = first;

    for next_part in parts {
        if !current.contains_key(pending_key) {
            current.insert(
                Cow::Borrowed(pending_key),
                ParsedVal::Object(IndexMap::new()),
            );
        }
        match current.get_mut(pending_key) {
            Some(ParsedVal::Object(next_map)) => current = next_map,
            _ => {
                return Err(Error::parse_err(
                    line_idx,
                    content,
                    format!("Cannot nest into non-object at \"{}\"", pending_key),
                ));
            }
        }
        pending_key = next_part;
    }

    set_key_or_throw(
        current,
        Cow::Borrowed(pending_key),
        value,
        line_idx,
        content,
    )
}

// ============================================================================
// Serde Deserializer Implementation
// ============================================================================

pub struct Deserializer<'de> {
    root: Option<ParsedVal<'de>>,
}

impl<'de> Deserializer<'de> {
    pub fn from_str(input: &'de str) -> Result<Self> {
        let mut parser = Parser::new(input);
        let root = parser.parse_document()?;
        Ok(Self { root: Some(root) })
    }

    pub fn finish(&self) -> Result<()> {
        Ok(())
    }
}

impl<'de, 'a> de::Deserializer<'de> for &'a mut Deserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let val = self
            .root
            .take()
            .ok_or_else(|| Error::custom_msg("Deserializer already consumed"))?;
        val.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match &self.root {
            Some(ParsedVal::Null) => {
                self.root.take();
                visitor.visit_none()
            }
            Some(_) => visitor.visit_some(self),
            None => Err(Error::custom_msg("Deserializer already consumed")),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        let val = self
            .root
            .take()
            .ok_or_else(|| Error::custom_msg("Deserializer already consumed"))?;
        val.deserialize_enum(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

impl<'de> ParsedVal<'de> {
    fn deserialize_enum<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            ParsedVal::Str(s) => visitor.visit_enum(s.into_deserializer()),
            ParsedVal::Object(mut map) if map.len() == 1 => {
                let (variant, payload) = map.pop().unwrap();
                visitor.visit_enum(EnumAccessor { variant, payload })
            }
            _ => Err(Error::custom_msg("Expected string or single-key object for enum")),
        }
    }
}

impl<'de> de::Deserializer<'de> for ParsedVal<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            ParsedVal::Null => visitor.visit_unit(),
            ParsedVal::Bool(b) => visitor.visit_bool(b),
            ParsedVal::Int(i) => visitor.visit_i64(i),
            ParsedVal::UInt(u) => visitor.visit_u64(u),
            ParsedVal::Float(f) => visitor.visit_f64(f),
            ParsedVal::Str(Cow::Borrowed(s)) => visitor.visit_borrowed_str(s),
            ParsedVal::Str(Cow::Owned(s)) => visitor.visit_string(s),
            ParsedVal::Array(arr) => visitor.visit_seq(SeqDeserializer {
                iter: arr.into_iter(),
            }),
            ParsedVal::Object(map) => visitor.visit_map(MapDeserializer {
                iter: map.into_iter(),
                next_val: None,
            }),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            ParsedVal::Null => visitor.visit_none(),
            other => visitor.visit_some(other),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_enum(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

struct SeqDeserializer<'de> {
    iter: std::vec::IntoIter<ParsedVal<'de>>,
}

impl<'de> SeqAccess<'de> for SeqDeserializer<'de> {
    type Error = Error;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>> {
        match self.iter.next() {
            Some(val) => seed.deserialize(val).map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct MapDeserializer<'de> {
    iter: indexmap::map::IntoIter<Cow<'de, str>, ParsedVal<'de>>,
    next_val: Option<ParsedVal<'de>>,
}

impl<'de> MapAccess<'de> for MapDeserializer<'de> {
    type Error = Error;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        match self.iter.next() {
            Some((k, v)) => {
                self.next_val = Some(v);
                seed.deserialize(ParsedVal::Str(k)).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        let val = self
            .next_val
            .take()
            .ok_or_else(|| Error::custom_msg("next_value_seed called before next_key_seed"))?;
        seed.deserialize(val)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct EnumAccessor<'de> {
    variant: Cow<'de, str>,
    payload: ParsedVal<'de>,
}

impl<'de> de::EnumAccess<'de> for EnumAccessor<'de> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V: de::DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant)> {
        let val = seed.deserialize(ParsedVal::Str(self.variant.clone()))?;
        Ok((val, self))
    }
}

impl<'de> de::VariantAccess<'de> for EnumAccessor<'de> {
    type Error = Error;

    fn unit_variant(self) -> Result<()> {
        match self.payload {
            ParsedVal::Null => Ok(()),
            _ => Err(Error::custom_msg("Expected null for unit variant")),
        }
    }

    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self.payload)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value> {
        de::Deserializer::deserialize_seq(self.payload, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        de::Deserializer::deserialize_map(self.payload, visitor)
    }
}

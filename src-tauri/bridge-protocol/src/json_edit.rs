use crate::{parse_bridge_command, JsonFormat, JsonIndent, JsonLineEnding, ManagedProfileRecord};
use serde::{Deserialize, Serialize};
use std::ops::Range;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertedSlice {
    pub offset: usize,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StatusLineInstallEdit {
    ReplacedCommandLiteral {
        original_raw_literal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inserted_type: Option<InsertedSlice>,
    },
    InsertedStatusLineMember {
        inserted: InsertedSlice,
    },
    InsertedIntoStatusLine {
        inserted: InsertedSlice,
        inserted_type: bool,
    },
    CreatedFile {
        file_existed: bool,
        original_empty_bytes: String,
        created_contents: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectMemberSpan {
    pub key: String,
    pub key_span: Range<usize>,
    pub colon_pos: usize,
    pub value_span: Range<usize>,
    pub value_kind: ScannedValueKind,
    pub comma_after: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScannedValueKind {
    String(String),
    Object(ObjectSpan),
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectSpan {
    pub open_brace: usize,
    pub close_brace: usize,
    pub members: Vec<ObjectMemberSpan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectEditPlan {
    pub next_bytes: Vec<u8>,
    pub install_edit: StatusLineInstallEdit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoreAction {
    WriteBytes(Vec<u8>),
    RemoveFile,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreEditPlan {
    pub action: RestoreAction,
    pub outcome: crate::RestoreOutcome,
}

pub fn scan_root_object(raw_bytes: &[u8]) -> Result<ObjectSpan, String> {
    let (_, body) = crate::strip_utf8_bom(raw_bytes);
    let _ = std::str::from_utf8(body)
        .map_err(|error| format!("설정 파일이 올바른 UTF-8이 아닙니다: {error}"))?;
    // Validate full RFC 8259 JSON grammar upfront before scanning byte spans.
    let _ = crate::parse_json_bytes(raw_bytes)
        .map_err(|error| format!("설정 JSON을 해석할 수 없습니다: {error}"))?;

    let start_offset = raw_bytes.len() - body.len();
    let pos = skip_ws(raw_bytes, start_offset);
    if raw_bytes.get(pos) != Some(&b'{') {
        return Err("설정 파일 루트가 JSON 객체가 아닙니다.".to_string());
    }
    let (root, next_pos) = scan_object(raw_bytes, pos, true)?;
    let end_pos = skip_ws(raw_bytes, next_pos);
    if end_pos != raw_bytes.len() {
        return Err("설정 JSON 뒤에 예상치 못한 내용이 있어 수정하지 않았습니다.".to_string());
    }
    Ok(root)
}

fn scan_object(
    bytes: &[u8],
    open_pos: usize,
    expand_statusline: bool,
) -> Result<(ObjectSpan, usize), String> {
    if bytes.get(open_pos) != Some(&b'{') {
        return Err("JSON 객체 시작('{')을 찾을 수 없습니다.".to_string());
    }
    let mut pos = skip_ws(bytes, open_pos + 1);
    let mut members = Vec::new();
    if bytes.get(pos) == Some(&b'}') {
        return Ok((
            ObjectSpan {
                open_brace: open_pos,
                close_brace: pos,
                members,
            },
            pos + 1,
        ));
    }

    loop {
        let key_span = scan_string_literal(bytes, pos)?;
        let key: String = serde_json::from_slice(&bytes[key_span.clone()])
            .map_err(|error| format!("JSON 키 문자열을 해석할 수 없습니다: {error}"))?;
        pos = skip_ws(bytes, key_span.end);
        if bytes.get(pos) != Some(&b':') {
            return Err("JSON 객체 멤버에서 ':'을 찾을 수 없습니다.".to_string());
        }
        let colon_pos = pos;
        pos = skip_ws(bytes, colon_pos + 1);

        let (value_span, value_kind) = if bytes.get(pos) == Some(&b'"') {
            let span = scan_string_literal(bytes, pos)?;
            let decoded: String = serde_json::from_slice(&bytes[span.clone()])
                .map_err(|error| format!("JSON 문자열 값을 해석할 수 없습니다: {error}"))?;
            (span, ScannedValueKind::String(decoded))
        } else if expand_statusline && key == "statusLine" && bytes.get(pos) == Some(&b'{') {
            let (nested, after) = scan_object(bytes, pos, false)?;
            (pos..after, ScannedValueKind::Object(nested))
        } else {
            let span = skip_value(bytes, pos)?;
            (span, ScannedValueKind::Other)
        };

        pos = skip_ws(bytes, value_span.end);
        let comma_after = if bytes.get(pos) == Some(&b',') {
            let comma_pos = pos;
            pos = skip_ws(bytes, pos + 1);
            Some(comma_pos)
        } else {
            None
        };

        members.push(ObjectMemberSpan {
            key,
            key_span,
            colon_pos,
            value_span,
            value_kind,
            comma_after,
        });

        if comma_after.is_some() {
            continue;
        }
        if bytes.get(pos) == Some(&b'}') {
            return Ok((
                ObjectSpan {
                    open_brace: open_pos,
                    close_brace: pos,
                    members,
                },
                pos + 1,
            ));
        }
        return Err("JSON 객체 구분자(',' 또는 '}')를 찾을 수 없습니다.".to_string());
    }
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n') {
        pos += 1;
    }
    pos
}

fn scan_string_literal(bytes: &[u8], start: usize) -> Result<Range<usize>, String> {
    if bytes.get(start) != Some(&b'"') {
        return Err("JSON 문자열 시작 따옴표를 찾을 수 없습니다.".to_string());
    }
    let mut pos = start + 1;
    while pos < bytes.len() {
        match bytes[pos] {
            b'"' => return Ok(start..(pos + 1)),
            b'\\' => {
                if pos + 1 >= bytes.len() {
                    return Err("JSON 문자열 이스케이프가 완결되지 않았습니다.".to_string());
                }
                pos += 2;
            }
            0x00..=0x1F => {
                return Err("JSON 문자열에 허용되지 않은 제어 문자가 있습니다.".to_string());
            }
            _ => pos += 1,
        }
    }
    Err("닫히지 않은 JSON 문자열입니다.".to_string())
}

fn skip_value(bytes: &[u8], start: usize) -> Result<Range<usize>, String> {
    let pos = skip_ws(bytes, start);
    let Some(&first) = bytes.get(pos) else {
        return Err("예상치 못한 JSON 끝입니다.".to_string());
    };
    match first {
        b'"' => scan_string_literal(bytes, pos),
        b'{' => {
            let mut cur = skip_ws(bytes, pos + 1);
            if bytes.get(cur) == Some(&b'}') {
                return Ok(pos..(cur + 1));
            }
            loop {
                let key_span = scan_string_literal(bytes, cur)?;
                cur = skip_ws(bytes, key_span.end);
                if bytes.get(cur) != Some(&b':') {
                    return Err("중첩 객체에서 ':'을 찾을 수 없습니다.".to_string());
                }
                let val_span = skip_value(bytes, cur + 1)?;
                cur = skip_ws(bytes, val_span.end);
                match bytes.get(cur) {
                    Some(b',') => cur = skip_ws(bytes, cur + 1),
                    Some(b'}') => return Ok(pos..(cur + 1)),
                    _ => return Err("중첩 객체가 올바르게 닫히지 않았습니다.".to_string()),
                }
            }
        }
        b'[' => {
            let mut cur = skip_ws(bytes, pos + 1);
            if bytes.get(cur) == Some(&b']') {
                return Ok(pos..(cur + 1));
            }
            loop {
                let elem_span = skip_value(bytes, cur)?;
                cur = skip_ws(bytes, elem_span.end);
                match bytes.get(cur) {
                    Some(b',') => cur = skip_ws(bytes, cur + 1),
                    Some(b']') => return Ok(pos..(cur + 1)),
                    _ => return Err("배열이 올바르게 닫히지 않았습니다.".to_string()),
                }
            }
        }
        b't' => {
            if bytes[pos..].starts_with(b"true") {
                Ok(pos..(pos + 4))
            } else {
                Err("잘못된 JSON 리터럴입니다.".to_string())
            }
        }
        b'f' => {
            if bytes[pos..].starts_with(b"false") {
                Ok(pos..(pos + 5))
            } else {
                Err("잘못된 JSON 리터럴입니다.".to_string())
            }
        }
        b'n' => {
            if bytes[pos..].starts_with(b"null") {
                Ok(pos..(pos + 4))
            } else {
                Err("잘못된 JSON 리터럴입니다.".to_string())
            }
        }
        b'-' | b'0'..=b'9' => {
            let mut cur = pos + 1;
            while cur < bytes.len()
                && matches!(bytes[cur], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            {
                cur += 1;
            }
            Ok(pos..cur)
        }
        _ => Err("알 수 없는 JSON 값입니다.".to_string()),
    }
}

fn find_unique_member<'a>(
    obj: &'a ObjectSpan,
    key: &str,
    duplicate_err: &str,
) -> Result<Option<(usize, &'a ObjectMemberSpan)>, String> {
    let mut found = None;
    for (idx, member) in obj.members.iter().enumerate() {
        if member.key == key {
            if found.is_some() {
                return Err(duplicate_err.to_string());
            }
            found = Some((idx, member));
        }
    }
    Ok(found)
}

fn encode_json_string(value: &str) -> Result<String, String> {
    serde_json::to_string(value)
        .map_err(|error| format!("명령 문자열을 JSON으로 인코딩할 수 없습니다: {error}"))
}

fn newline_str(line_ending: JsonLineEnding) -> &'static str {
    match line_ending {
        JsonLineEnding::Lf => "\n",
        JsonLineEnding::Crlf => "\r\n",
    }
}

fn indent_unit_str(format: &JsonFormat) -> &str {
    match &format.indent {
        JsonIndent::Pretty(unit) if !unit.is_empty() => unit.as_str(),
        _ => "  ",
    }
}

fn line_indent_at(bytes: &[u8], pos: usize) -> String {
    let line_start = bytes[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let prefix = &bytes[line_start..pos];
    let indent_len = prefix
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    String::from_utf8_lossy(&prefix[..indent_len]).into_owned()
}

fn is_at_line_start_indent(bytes: &[u8], pos: usize) -> bool {
    let line_start = bytes[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    bytes[line_start..pos]
        .iter()
        .all(|&b| b == b' ' || b == b'\t')
}

fn detect_colon_sep(bytes: &[u8], member: &ObjectMemberSpan) -> &'static str {
    let between = &bytes[(member.colon_pos + 1)..member.value_span.start];
    if between.is_empty() {
        ":"
    } else {
        ": "
    }
}

fn detect_inline_comma_sep(bytes: &[u8], obj: &ObjectSpan) -> &'static str {
    for window in obj.members.windows(2) {
        if let Some(comma) = window[0].comma_after {
            let between = &bytes[(comma + 1)..window[1].key_span.start];
            return if between.is_empty() { "," } else { ", " };
        }
    }
    if let Some(last) = obj.members.last() {
        if detect_colon_sep(bytes, last) == ":" {
            ","
        } else {
            ", "
        }
    } else {
        ", "
    }
}

fn build_member_insertion(
    raw_bytes: &[u8],
    obj: &ObjectSpan,
    format: &JsonFormat,
    entries: &[(&str, String)],
) -> InsertedSlice {
    let nl = newline_str(format.line_ending);
    let unit = indent_unit_str(format);
    let obj_slice = &raw_bytes[obj.open_brace..=obj.close_brace];
    let is_multiline = obj_slice.contains(&b'\n');

    if let Some(last) = obj.members.last() {
        let offset = last.value_span.end;
        let colon = detect_colon_sep(raw_bytes, last);
        if is_multiline && is_at_line_start_indent(raw_bytes, last.key_span.start) {
            let member_indent = line_indent_at(raw_bytes, last.key_span.start);
            let mut text = String::new();
            for (key, value_json) in entries {
                text.push(',');
                text.push_str(nl);
                text.push_str(&member_indent);
                text.push('"');
                text.push_str(key);
                text.push('"');
                text.push_str(colon);
                text.push_str(value_json);
            }
            InsertedSlice { offset, text }
        } else {
            let comma = detect_inline_comma_sep(raw_bytes, obj);
            let mut text = String::new();
            for (key, value_json) in entries {
                text.push_str(comma);
                text.push('"');
                text.push_str(key);
                text.push('"');
                text.push_str(colon);
                text.push_str(value_json);
            }
            InsertedSlice { offset, text }
        }
    } else {
        let offset = obj.open_brace + 1;
        let parent_indent = line_indent_at(raw_bytes, obj.open_brace);
        let member_indent = format!("{parent_indent}{unit}");
        let inner_has_newline = raw_bytes[(obj.open_brace + 1)..obj.close_brace].contains(&b'\n');
        let mut text = String::new();
        for (idx, (key, value_json)) in entries.iter().enumerate() {
            if idx > 0 {
                text.push(',');
            }
            text.push_str(nl);
            text.push_str(&member_indent);
            text.push('"');
            text.push_str(key);
            text.push('"');
            text.push_str(": ");
            text.push_str(value_json);
        }
        if !inner_has_newline {
            text.push_str(nl);
            text.push_str(&parent_indent);
        }
        InsertedSlice { offset, text }
    }
}

fn build_statusline_object_value_text(
    raw_bytes: &[u8],
    root: &ObjectSpan,
    format: &JsonFormat,
    encoded_command: &str,
) -> String {
    let nl = newline_str(format.line_ending);
    let unit = indent_unit_str(format);
    let obj_slice = &raw_bytes[root.open_brace..=root.close_brace];
    let is_multiline = obj_slice.contains(&b'\n');

    if let Some(last) = root.members.last() {
        let colon = detect_colon_sep(raw_bytes, last);
        if is_multiline && is_at_line_start_indent(raw_bytes, last.key_span.start) {
            let member_indent = line_indent_at(raw_bytes, last.key_span.start);
            let step = if !member_indent.is_empty() {
                member_indent.as_str()
            } else {
                unit
            };
            let child_indent = format!("{member_indent}{step}");
            format!(
                "{{{nl}{child_indent}\"type\"{colon}\"command\",{nl}{child_indent}\"command\"{colon}{encoded_command}{nl}{member_indent}}}"
            )
        } else {
            let comma = detect_inline_comma_sep(raw_bytes, root);
            format!("{{\"type\"{colon}\"command\"{comma}\"command\"{colon}{encoded_command}}}")
        }
    } else {
        let parent_indent = line_indent_at(raw_bytes, root.open_brace);
        let member_indent = format!("{parent_indent}{unit}");
        let child_indent = format!("{member_indent}{unit}");
        format!(
            "{{{nl}{child_indent}\"type\": \"command\",{nl}{child_indent}\"command\": {encoded_command}{nl}{member_indent}}}"
        )
    }
}

fn replace_range(bytes: &[u8], range: Range<usize>, replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() - range.len() + replacement.len());
    out.extend_from_slice(&bytes[..range.start]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&bytes[range.end..]);
    out
}

fn insert_at(bytes: &[u8], offset: usize, insertion: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + insertion.len());
    out.extend_from_slice(&bytes[..offset]);
    out.extend_from_slice(insertion);
    out.extend_from_slice(&bytes[offset..]);
    out
}

fn remove_member_structurally(bytes: &[u8], obj: &ObjectSpan, index: usize) -> Vec<u8> {
    let remove_range = if index + 1 < obj.members.len() {
        obj.members[index].key_span.start..obj.members[index + 1].key_span.start
    } else if index > 0 {
        obj.members[index - 1].value_span.end..obj.members[index].value_span.end
    } else {
        (obj.open_brace + 1)..obj.close_brace
    };
    replace_range(bytes, remove_range, b"")
}

/// Plans a minimal surgical text edit to connect/reconnect/repair `statusLine`.
///
/// Refuses to write (returns `Err`) whenever the file structure is ambiguous (e.g. duplicate
/// `statusLine`/`command`/`type` keys, non-object `statusLine`, non-string `command`, invalid JSON)
/// instead of falling back to full re-serialization.
pub fn plan_statusline_connect(
    initial_bytes: Option<&[u8]>,
    installed_command: &str,
    preserve_existing_edit: Option<&StatusLineInstallEdit>,
) -> Result<ConnectEditPlan, String> {
    let encoded_command = encode_json_string(installed_command)?;

    // Case 1: Missing file or blank/whitespace-only file.
    let is_blank = match initial_bytes {
        None => true,
        Some(bytes) => crate::strip_utf8_bom(bytes)
            .1
            .iter()
            .all(u8::is_ascii_whitespace),
    };
    if is_blank {
        let (has_bom, original_empty_bytes) = match initial_bytes {
            Some(bytes) => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|error| format!("설정 파일이 올바른 UTF-8이 아닙니다: {error}"))?;
                (bytes.starts_with(UTF8_BOM), text.to_string())
            }
            None => (false, String::new()),
        };
        let mut created = String::new();
        if has_bom {
            created.push('\u{FEFF}');
        }
        created.push_str(&format!(
            "{{\n  \"statusLine\": {{\n    \"type\": \"command\",\n    \"command\": {encoded_command}\n  }}\n}}\n"
        ));
        return Ok(ConnectEditPlan {
            next_bytes: created.as_bytes().to_vec(),
            install_edit: StatusLineInstallEdit::CreatedFile {
                file_existed: initial_bytes.is_some(),
                original_empty_bytes,
                created_contents: created,
            },
        });
    }

    let raw_bytes = initial_bytes.expect("checked non-blank");
    let root = scan_root_object(raw_bytes)?;
    let format = JsonFormat::detect(raw_bytes);

    let status_line_member = find_unique_member(
        &root,
        "statusLine",
        "설정 파일에 중복된 statusLine 키가 있어 안전하게 수정할 수 없습니다.",
    )?;

    match status_line_member {
        // Case 2: No `statusLine` key in root object -> insert a single member.
        None => {
            let value_text =
                build_statusline_object_value_text(raw_bytes, &root, &format, &encoded_command);
            let inserted =
                build_member_insertion(raw_bytes, &root, &format, &[("statusLine", value_text)]);
            let next_bytes = insert_at(raw_bytes, inserted.offset, inserted.text.as_bytes());
            validate_edited_json(&next_bytes)?;
            Ok(ConnectEditPlan {
                next_bytes,
                install_edit: StatusLineInstallEdit::InsertedStatusLineMember { inserted },
            })
        }
        // Case 3: `statusLine` exists -> must be a JSON object.
        Some((_, member)) => {
            let ScannedValueKind::Object(sl_obj) = &member.value_kind else {
                return Err(
                    "statusLine 항목이 JSON 객체가 아니어서 설정 파일을 수정하지 않았습니다."
                        .to_string(),
                );
            };
            let type_member = find_unique_member(
                sl_obj,
                "type",
                "statusLine 객체 안에 중복된 type 키가 있어 안전하게 수정할 수 없습니다.",
            )?;
            let command_member = find_unique_member(
                sl_obj,
                "command",
                "statusLine 객체 안에 중복된 command 키가 있어 안전하게 수정할 수 없습니다.",
            )?;

            match command_member {
                // Case 3a: `statusLine.command` exists -> replace ONLY its string literal span.
                Some((_, cmd_member)) => {
                    let ScannedValueKind::String(_) = &cmd_member.value_kind else {
                        return Err(
                            "statusLine.command 값이 문자열이 아니어서 설정 파일을 수정하지 않았습니다."
                                .to_string(),
                        );
                    };
                    let original_raw_literal =
                        String::from_utf8(raw_bytes[cmd_member.value_span.clone()].to_vec())
                            .map_err(|error| {
                                format!(
                                    "statusLine.command 문자열이 올바른 UTF-8이 아닙니다: {error}"
                                )
                            })?;

                    let mut next_bytes = replace_range(
                        raw_bytes,
                        cmd_member.value_span.clone(),
                        encoded_command.as_bytes(),
                    );
                    let mut inserted_type = None;
                    if type_member.is_none() {
                        // Re-scan to insert `"type": "command"` accurately after command replacement.
                        let updated_root = scan_root_object(&next_bytes)?;
                        let Some((_, updated_sl_member)) = find_unique_member(
                            &updated_root,
                            "statusLine",
                            "중복된 statusLine 키",
                        )?
                        else {
                            return Err("statusLine 위치를 다시 확인할 수 없습니다.".to_string());
                        };
                        let ScannedValueKind::Object(updated_sl_obj) =
                            &updated_sl_member.value_kind
                        else {
                            return Err(
                                "statusLine 객체 위치를 다시 확인할 수 없습니다.".to_string()
                            );
                        };
                        let updated_format = JsonFormat::detect(&next_bytes);
                        let slice = build_member_insertion(
                            &next_bytes,
                            updated_sl_obj,
                            &updated_format,
                            &[("type", "\"command\"".to_string())],
                        );
                        next_bytes = insert_at(&next_bytes, slice.offset, slice.text.as_bytes());
                        inserted_type = Some(slice);
                    }
                    validate_edited_json(&next_bytes)?;

                    let install_edit = match preserve_existing_edit {
                        Some(existing) => update_preserved_edit_after_command_replace(
                            existing,
                            &cmd_member.value_span,
                            &encoded_command,
                            &next_bytes,
                        ),
                        None => StatusLineInstallEdit::ReplacedCommandLiteral {
                            original_raw_literal,
                            inserted_type,
                        },
                    };
                    Ok(ConnectEditPlan {
                        next_bytes,
                        install_edit,
                    })
                }
                // Case 3b: `statusLine` object exists, `command` key is missing -> insert inside `statusLine`.
                None => {
                    let mut entries: Vec<(&str, String)> = Vec::new();
                    let inserted_type = type_member.is_none();
                    if inserted_type {
                        entries.push(("type", "\"command\"".to_string()));
                    }
                    entries.push(("command", encoded_command));
                    let inserted = build_member_insertion(raw_bytes, sl_obj, &format, &entries);
                    let next_bytes =
                        insert_at(raw_bytes, inserted.offset, inserted.text.as_bytes());
                    validate_edited_json(&next_bytes)?;
                    Ok(ConnectEditPlan {
                        next_bytes,
                        install_edit: StatusLineInstallEdit::InsertedIntoStatusLine {
                            inserted,
                            inserted_type,
                        },
                    })
                }
            }
        }
    }
}

fn update_preserved_edit_after_command_replace(
    existing: &StatusLineInstallEdit,
    replaced_span: &Range<usize>,
    encoded_command: &str,
    next_bytes: &[u8],
) -> StatusLineInstallEdit {
    match existing {
        StatusLineInstallEdit::ReplacedCommandLiteral { .. } => existing.clone(),
        StatusLineInstallEdit::InsertedStatusLineMember { inserted } => {
            if let Some(updated) =
                splice_inside_inserted_slice(inserted, replaced_span, encoded_command)
            {
                StatusLineInstallEdit::InsertedStatusLineMember { inserted: updated }
            } else {
                existing.clone()
            }
        }
        StatusLineInstallEdit::InsertedIntoStatusLine {
            inserted,
            inserted_type,
        } => {
            if let Some(updated) =
                splice_inside_inserted_slice(inserted, replaced_span, encoded_command)
            {
                StatusLineInstallEdit::InsertedIntoStatusLine {
                    inserted: updated,
                    inserted_type: *inserted_type,
                }
            } else {
                existing.clone()
            }
        }
        StatusLineInstallEdit::CreatedFile {
            file_existed,
            original_empty_bytes,
            ..
        } => StatusLineInstallEdit::CreatedFile {
            file_existed: *file_existed,
            original_empty_bytes: original_empty_bytes.clone(),
            created_contents: String::from_utf8_lossy(next_bytes).into_owned(),
        },
    }
}

fn splice_inside_inserted_slice(
    slice: &InsertedSlice,
    replaced_span: &Range<usize>,
    encoded_command: &str,
) -> Option<InsertedSlice> {
    let slice_end = slice.offset + slice.text.len();
    if replaced_span.start < slice.offset || replaced_span.end > slice_end {
        return None;
    }
    let rel_start = replaced_span.start - slice.offset;
    let rel_end = replaced_span.end - slice.offset;
    let mut updated_text =
        String::with_capacity(slice.text.len() - (rel_end - rel_start) + encoded_command.len());
    updated_text.push_str(&slice.text[..rel_start]);
    updated_text.push_str(encoded_command);
    updated_text.push_str(&slice.text[rel_end..]);
    Some(InsertedSlice {
        offset: slice.offset,
        text: updated_text,
    })
}

/// Plans a minimal surgical text edit to disconnect / restore `statusLine`.
pub fn plan_statusline_restore(
    raw_bytes: &[u8],
    record: Option<&ManagedProfileRecord>,
) -> Result<RestoreEditPlan, String> {
    let root = scan_root_object(raw_bytes)?;
    let status_line_entry = find_unique_member(
        &root,
        "statusLine",
        "설정 파일에 중복된 statusLine 키가 있어 안전하게 복원할 수 없습니다.",
    )?;
    let Some((sl_index, sl_member)) = status_line_entry else {
        return Ok(RestoreEditPlan {
            action: RestoreAction::WriteBytes(raw_bytes.to_vec()),
            outcome: crate::RestoreOutcome::SkippedNotOwned,
        });
    };
    let ScannedValueKind::Object(sl_obj) = &sl_member.value_kind else {
        return Err(
            "statusLine 항목이 JSON 객체가 아니어서 설정 파일을 수정하지 않았습니다.".to_string(),
        );
    };
    let _ = find_unique_member(
        sl_obj,
        "type",
        "statusLine 객체 안에 중복된 type 키가 있어 안전하게 복원할 수 없습니다.",
    )?;
    let command_entry = find_unique_member(
        sl_obj,
        "command",
        "statusLine 객체 안에 중복된 command 키가 있어 안전하게 복원할 수 없습니다.",
    )?;
    let Some((cmd_index, cmd_member)) = command_entry else {
        return Ok(RestoreEditPlan {
            action: RestoreAction::WriteBytes(raw_bytes.to_vec()),
            outcome: crate::RestoreOutcome::SkippedNotOwned,
        });
    };
    let ScannedValueKind::String(current_command) = &cmd_member.value_kind else {
        return Err(
            "statusLine.command 값이 문자열이 아니어서 설정 파일을 수정하지 않았습니다."
                .to_string(),
        );
    };

    let exact_match = record.is_some_and(|rec| rec.installed_command == *current_command);
    if exact_match {
        let rec = record.expect("exact match requires record");
        let action = match &rec.install_edit {
            Some(StatusLineInstallEdit::CreatedFile {
                file_existed,
                original_empty_bytes,
                created_contents,
            }) => {
                if raw_bytes == created_contents.as_bytes() {
                    if *file_existed {
                        RestoreAction::WriteBytes(original_empty_bytes.as_bytes().to_vec())
                    } else {
                        RestoreAction::RemoveFile
                    }
                } else {
                    let next = remove_member_structurally(raw_bytes, &root, sl_index);
                    validate_edited_json(&next)?;
                    RestoreAction::WriteBytes(next)
                }
            }
            Some(StatusLineInstallEdit::ReplacedCommandLiteral {
                original_raw_literal,
                inserted_type,
            }) => {
                // Remove inserted `"type"` first (while command span is still at its original
                // offset if `"type"` was appended after it), then restore `command` literal.
                let after_type = if let Some(type_slice) = inserted_type {
                    if let Some(removed) = try_remove_exact_slice(raw_bytes, type_slice, false) {
                        removed
                    } else {
                        remove_structural_type(raw_bytes)?
                    }
                } else {
                    raw_bytes.to_vec()
                };
                let next = replace_command_literal_in_bytes(&after_type, original_raw_literal)?;
                validate_edited_json(&next)?;
                RestoreAction::WriteBytes(next)
            }
            Some(StatusLineInstallEdit::InsertedStatusLineMember { inserted }) => {
                if let Some(next) = try_remove_exact_slice(raw_bytes, inserted, true) {
                    RestoreAction::WriteBytes(next)
                } else {
                    let next = remove_member_structurally(raw_bytes, &root, sl_index);
                    validate_edited_json(&next)?;
                    RestoreAction::WriteBytes(next)
                }
            }
            Some(StatusLineInstallEdit::InsertedIntoStatusLine {
                inserted,
                inserted_type,
            }) => {
                if let Some(next) = try_remove_exact_slice(raw_bytes, inserted, false) {
                    RestoreAction::WriteBytes(next)
                } else {
                    let next = remove_statusline_inserted_members(
                        raw_bytes,
                        sl_obj,
                        cmd_index,
                        *inserted_type,
                    )?;
                    validate_edited_json(&next)?;
                    RestoreAction::WriteBytes(next)
                }
            }
            None => {
                let next = match rec.original_command.as_deref() {
                    Some(orig) if !orig.trim().is_empty() => {
                        let encoded = encode_json_string(orig)?;
                        replace_range(raw_bytes, cmd_member.value_span.clone(), encoded.as_bytes())
                    }
                    _ => remove_member_structurally(raw_bytes, &root, sl_index),
                };
                validate_edited_json(&next)?;
                RestoreAction::WriteBytes(next)
            }
        };
        return Ok(RestoreEditPlan {
            action,
            outcome: crate::RestoreOutcome::RestoredExact,
        });
    }

    if let Some(parsed) = parse_bridge_command(current_command) {
        let next = match parsed.original_command() {
            Some(inner) if !inner.trim().is_empty() => {
                let encoded = encode_json_string(inner)?;
                replace_range(raw_bytes, cmd_member.value_span.clone(), encoded.as_bytes())
            }
            _ => remove_member_structurally(raw_bytes, &root, sl_index),
        };
        validate_edited_json(&next)?;
        return Ok(RestoreEditPlan {
            action: RestoreAction::WriteBytes(next),
            outcome: crate::RestoreOutcome::PeeledBridgeLayer,
        });
    }

    Ok(RestoreEditPlan {
        action: RestoreAction::WriteBytes(raw_bytes.to_vec()),
        outcome: crate::RestoreOutcome::SkippedNotOwned,
    })
}

fn try_remove_exact_slice(
    raw_bytes: &[u8],
    slice: &InsertedSlice,
    expect_statusline_removed: bool,
) -> Option<Vec<u8>> {
    let end = slice.offset.checked_add(slice.text.len())?;
    if end > raw_bytes.len() || &raw_bytes[slice.offset..end] != slice.text.as_bytes() {
        return None;
    }
    let candidate = replace_range(raw_bytes, slice.offset..end, b"");
    let parsed = crate::parse_json_bytes(&candidate).ok()?;
    let obj = parsed.as_object()?;
    if expect_statusline_removed && obj.contains_key("statusLine") {
        return None;
    }
    Some(candidate)
}

fn remove_structural_type(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let root = scan_root_object(bytes)?;
    let Some((_, sl_member)) = find_unique_member(&root, "statusLine", "중복된 statusLine 키")?
    else {
        return Ok(bytes.to_vec());
    };
    let ScannedValueKind::Object(sl_obj) = &sl_member.value_kind else {
        return Ok(bytes.to_vec());
    };
    if let Some((type_idx, _)) = find_unique_member(sl_obj, "type", "중복된 type 키")? {
        return Ok(remove_member_structurally(bytes, sl_obj, type_idx));
    }
    Ok(bytes.to_vec())
}

fn replace_command_literal_in_bytes(
    bytes: &[u8],
    original_raw_literal: &str,
) -> Result<Vec<u8>, String> {
    let root = scan_root_object(bytes)?;
    let Some((_, sl_member)) = find_unique_member(&root, "statusLine", "중복된 statusLine 키")?
    else {
        return Err("statusLine 위치를 다시 확인할 수 없습니다.".to_string());
    };
    let ScannedValueKind::Object(sl_obj) = &sl_member.value_kind else {
        return Err("statusLine 항목이 JSON 객체가 아닙니다.".to_string());
    };
    let Some((_, cmd_member)) = find_unique_member(sl_obj, "command", "중복된 command 키")?
    else {
        return Err("statusLine.command 위치를 다시 확인할 수 없습니다.".to_string());
    };
    Ok(replace_range(
        bytes,
        cmd_member.value_span.clone(),
        original_raw_literal.as_bytes(),
    ))
}

fn remove_statusline_inserted_members(
    raw_bytes: &[u8],
    sl_obj: &ObjectSpan,
    cmd_index: usize,
    inserted_type: bool,
) -> Result<Vec<u8>, String> {
    let mut next = remove_member_structurally(raw_bytes, sl_obj, cmd_index);
    if inserted_type {
        let root = scan_root_object(&next)?;
        if let Some((_, sl_member)) =
            find_unique_member(&root, "statusLine", "중복된 statusLine 키")?
        {
            if let ScannedValueKind::Object(updated_sl_obj) = &sl_member.value_kind {
                if let Some((type_idx, _)) =
                    find_unique_member(updated_sl_obj, "type", "중복된 type 키")?
                {
                    next = remove_member_structurally(&next, updated_sl_obj, type_idx);
                }
            }
        }
    }
    Ok(next)
}

fn validate_edited_json(bytes: &[u8]) -> Result<(), String> {
    crate::parse_json_bytes(bytes)
        .map(|_| ())
        .map_err(|error| format!("편집 후 JSON 검증에 실패했습니다: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn common_prefix_suffix(a: &[u8], b: &[u8]) -> (usize, usize) {
        let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
        let rem_a = &a[prefix..];
        let rem_b = &b[prefix..];
        let suffix = rem_a
            .iter()
            .rev()
            .zip(rem_b.iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        (prefix, suffix)
    }

    #[test]
    fn scanner_tracks_exact_spans_across_escapes_nesting_and_bom() {
        let raw = [
            UTF8_BOM,
            br#"{"weird\"key\\1": ["a\"b", {"nested": "{}"}], "statusLine": {"type": "command", "command": "node \"C:\\My App\\run.js\" \uD83D\uDD25"}}"#,
        ]
        .concat();
        let root = scan_root_object(&raw).unwrap();
        assert_eq!(root.members.len(), 2);
        assert_eq!(root.members[0].key, "weird\"key\\1");
        assert_eq!(root.members[1].key, "statusLine");
        let ScannedValueKind::Object(sl) = &root.members[1].value_kind else {
            panic!("expected statusLine object");
        };
        assert_eq!(sl.members.len(), 2);
        let cmd = &sl.members[1];
        assert_eq!(cmd.key, "command");
        assert_eq!(
            &raw[cmd.value_span.clone()],
            br#""node \"C:\\My App\\run.js\" \uD83D\uDD25""#
        );
        assert_eq!(
            cmd.value_kind,
            ScannedValueKind::String("node \"C:\\My App\\run.js\" 🔥".to_string())
        );
    }

    #[test]
    fn surgical_replace_changes_only_command_string_literal_bytes() {
        let raw = concat!(
            "{\n",
            "  \"permissions\": {\"allow\": [\"Read\", \"Bash(git:*)\"]},\n",
            "\n",
            "  \"statusLine\":{\"type\":\"command\",\"command\":\"node a.js\",\"padding\":2},\n",
            "  \"theme\":\"dark\"\n",
            "}\n"
        )
        .as_bytes();
        let root = scan_root_object(raw).unwrap();
        let ScannedValueKind::Object(sl) = &root.members[1].value_kind else {
            panic!("expected object");
        };
        let cmd_span = sl.members[1].value_span.clone();

        let plan = plan_statusline_connect(
            Some(raw),
            "C:/bin/quotapacer-bridge.exe statusline --chain bm9kZSBhLmpz",
            None,
        )
        .unwrap();
        let (prefix, suffix) = common_prefix_suffix(raw, &plan.next_bytes);
        assert!(
            prefix >= cmd_span.start,
            "modified bytes before command literal: prefix={prefix}, start={}",
            cmd_span.start
        );
        assert!(
            raw.len() - suffix <= cmd_span.end,
            "modified bytes after command literal: end={}, changed_end={}",
            cmd_span.end,
            raw.len() - suffix
        );
    }

    #[test]
    fn rejects_ambiguous_or_unexpected_structures_without_rewriting() {
        let duplicate_statusline =
            br#"{"statusLine":{"type":"command","command":"a"},"statusLine":{"type":"command","command":"b"}}"#;
        let err =
            plan_statusline_connect(Some(duplicate_statusline), "bridge statusline --sink", None)
                .unwrap_err();
        assert!(err.contains("중복된 statusLine"), "unexpected err: {err}");
        let restore_err = plan_statusline_restore(duplicate_statusline, None).unwrap_err();
        assert!(
            restore_err.contains("중복된 statusLine"),
            "unexpected err: {restore_err}"
        );

        let duplicate_command = br#"{"statusLine":{"type":"command","command":"a","command":"b"}}"#;
        assert!(
            plan_statusline_connect(Some(duplicate_command), "bridge statusline --sink", None)
                .unwrap_err()
                .contains("중복된 command")
        );
        assert!(plan_statusline_restore(duplicate_command, None)
            .unwrap_err()
            .contains("중복된 command"));

        let duplicate_type = br#"{"statusLine":{"type":"command","type":"command","command":"a"}}"#;
        assert!(
            plan_statusline_connect(Some(duplicate_type), "bridge statusline --sink", None)
                .unwrap_err()
                .contains("중복된 type")
        );

        let non_object_statusline = br#"{"statusLine":"raw-string"}"#;
        assert!(plan_statusline_connect(
            Some(non_object_statusline),
            "bridge statusline --sink",
            None
        )
        .unwrap_err()
        .contains("JSON 객체가 아니"));

        let null_statusline = br#"{"statusLine":null}"#;
        assert!(
            plan_statusline_connect(Some(null_statusline), "bridge statusline --sink", None)
                .unwrap_err()
                .contains("JSON 객체가 아니")
        );

        let non_string_command = br#"{"statusLine":{"type":"command","command":123}}"#;
        assert!(plan_statusline_connect(
            Some(non_string_command),
            "bridge statusline --sink",
            None
        )
        .unwrap_err()
        .contains("문자열이 아니"));

        let jsonc_comment = b"{\n  // comment\n  \"theme\": \"dark\"\n}\n";
        assert!(
            plan_statusline_connect(Some(jsonc_comment), "bridge statusline --sink", None).is_err()
        );
    }
}

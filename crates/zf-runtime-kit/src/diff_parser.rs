//! 统一 Diff（unified diff）解析工具，将运行时原生上报的 diff 文本转为结构化 `FileDiffEntry` 列表。

use zf_contracts::zeroflow_runtime::types::FileDiffEntry;

/// 剥离统一 Diff 头部路径中的时间戳后缀、外层引号与 `a/` / `b/` 前缀。
fn clean_header_path(raw: &str, expected_prefix: Option<&str>) -> Option<String> {
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim();
    if before_tab.is_empty() || before_tab == "/dev/null" {
        return None;
    }
    let unquoted = unquote_diff_path(before_tab);
    let stripped = match expected_prefix {
        Some(prefix) => unquoted.strip_prefix(prefix).unwrap_or(&unquoted),
        None => unquoted.as_str(),
    };
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// 解开 Git 对含特殊字符或非 ASCII UTF-8 路径添加的双引号与 C 风格转义（含 3 位八进制字节序列）。
fn unquote_diff_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if !(trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"')) {
        return trimmed.to_string();
    }
    let bytes = &trimmed.as_bytes()[1..trimmed.len() - 1];
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            match next {
                b'"' => {
                    out.push(b'"');
                    i += 2;
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b'a' => {
                    out.push(0x07);
                    i += 2;
                }
                b'b' => {
                    out.push(0x08);
                    i += 2;
                }
                b'f' => {
                    out.push(0x0C);
                    i += 2;
                }
                b'v' => {
                    out.push(0x0B);
                    i += 2;
                }
                b'0'..=b'3'
                    if i + 3 < bytes.len()
                        && (b'0'..=b'7').contains(&bytes[i + 2])
                        && (b'0'..=b'7').contains(&bytes[i + 3]) =>
                {
                    let val = ((next - b'0') << 6)
                        | ((bytes[i + 2] - b'0') << 3)
                        | (bytes[i + 3] - b'0');
                    out.push(val);
                    i += 4;
                }
                _ => {
                    out.push(b'\\');
                    out.push(next);
                    i += 2;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解析 `@@ -a[,b] +c[,d] @@` 头部声明的旧/新行配额（省略 `,count` 时默认按 1 行计）。
fn parse_hunk_header_counts(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ ")?;
    let header_end = rest.find(" @@")?;
    let mut parts = rest[..header_end].split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let parse_count = |spec: &str| -> Option<usize> {
        if let Some((_, count_str)) = spec.split_once(',') {
            count_str.parse::<usize>().ok()
        } else if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit()) {
            Some(1)
        } else {
            None
        }
    };
    Some((parse_count(old_part)?, parse_count(new_part)?))
}

/// 解析 `diff --git a/<old> b/<new>` 头行中的旧/新路径作为兜底值。
fn parse_diff_git_header(line: &str) -> (Option<String>, Option<String>) {
    let Some(rest) = line.strip_prefix("diff --git ") else {
        return (None, None);
    };
    let rest = rest.trim();
    if let Some((left, right)) = rest.split_once(" b/") {
        let old_p = clean_header_path(left, Some("a/"));
        let new_p = clean_header_path(right, None);
        return (old_p, new_p);
    }
    if let Some((left, right)) = rest.split_once(" \"b/") {
        let old_p = clean_header_path(left, Some("a/"));
        let new_raw = format!("\"b/{right}");
        let new_p = clean_header_path(&new_raw, Some("b/"));
        return (old_p, new_p);
    }
    let mut parts = rest.split_whitespace();
    let old_p = parts.next().and_then(|p| clean_header_path(p, Some("a/")));
    let new_p = parts.next().and_then(|p| clean_header_path(p, Some("b/")));
    (old_p, new_p)
}

/// 解析单个文件块（以 `diff --git` 或 `--- ` 起头）为 `FileDiffEntry`。
fn parse_file_block(lines: &[&str]) -> Option<FileDiffEntry> {
    if lines.is_empty() {
        return None;
    }

    let (git_old_path, git_new_path) = lines
        .first()
        .map(|l| parse_diff_git_header(l))
        .unwrap_or((None, None));

    let mut is_new = false;
    let mut is_deleted = false;
    let mut rename_from: Option<String> = None;
    let mut rename_to: Option<String> = None;
    let mut minus_path: Option<String> = None;
    let mut plus_path: Option<String> = None;
    let mut in_hunk = false;
    let mut additions: u32 = 0;
    let mut deletions: u32 = 0;

    for &line in lines {
        if line.starts_with("@@") {
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            if line.starts_with("new file mode ") {
                is_new = true;
            } else if line.starts_with("deleted file mode ") {
                is_deleted = true;
            } else if let Some(from) = line.strip_prefix("rename from ") {
                rename_from = Some(unquote_diff_path(from));
            } else if let Some(to) = line.strip_prefix("rename to ") {
                rename_to = Some(unquote_diff_path(to));
            } else if let Some(raw_minus) = line.strip_prefix("--- ") {
                let target = raw_minus.split('\t').next().unwrap_or(raw_minus).trim();
                if target == "/dev/null" {
                    is_new = true;
                } else {
                    minus_path = clean_header_path(raw_minus, Some("a/"));
                }
            } else if let Some(raw_plus) = line.strip_prefix("+++ ") {
                let target = raw_plus.split('\t').next().unwrap_or(raw_plus).trim();
                if target == "/dev/null" {
                    is_deleted = true;
                } else {
                    plus_path = clean_header_path(raw_plus, Some("b/"));
                }
            }
            continue;
        }

        if line.starts_with('+') {
            additions = additions.saturating_add(1);
        } else if line.starts_with('-') {
            deletions = deletions.saturating_add(1);
        }
    }

    let (status, path, old_path) = if rename_from.is_some() || rename_to.is_some() {
        let old = rename_from.or(minus_path).or(git_old_path);
        let new = rename_to.or(plus_path).or(git_new_path).unwrap_or_default();
        ("renamed".to_string(), new, old)
    } else if is_new {
        let new = plus_path
            .or(git_new_path)
            .or(git_old_path)
            .unwrap_or_default();
        ("added".to_string(), new, None)
    } else if is_deleted {
        let old = minus_path
            .or(git_old_path)
            .or(git_new_path)
            .unwrap_or_default();
        ("deleted".to_string(), old, None)
    } else {
        let target = plus_path
            .or(git_new_path)
            .or(minus_path)
            .or(git_old_path)
            .unwrap_or_default();
        ("modified".to_string(), target, None)
    };

    if path.is_empty() {
        return None;
    }

    Some(FileDiffEntry {
        path,
        old_path,
        status,
        unified_diff: lines.join("\n"),
        additions,
        deletions,
    })
}

/// 将标准 `git diff` / unified diff 文本解析为逐文件结构化变更列表。
pub fn parse_unified_diff(raw: &str) -> Vec<FileDiffEntry> {
    if raw.trim().is_empty() {
        return Vec::new();
    }

    let normalized: Vec<&str> = raw
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();

    let git_starts: Vec<usize> = normalized
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| line.starts_with("diff --git ").then_some(idx))
        .collect();

    let mut entries = Vec::new();
    if !git_starts.is_empty() {
        for (pos, &start) in git_starts.iter().enumerate() {
            let end = git_starts
                .get(pos + 1)
                .copied()
                .unwrap_or(normalized.len());
            if let Some(entry) = parse_file_block(&normalized[start..end]) {
                entries.push(entry);
            }
        }
        return entries;
    }

    // 兜底兼容无 `diff --git` 头的纯 unified diff：按 hunk 行配额跟踪边界，
    // 仅在 hunk 外部识别成对 `--- ` / `+++ ` 文件头，避免把正文里的 `--- `/`+++ ` 误切为新文件。
    let mut plain_starts = Vec::new();
    let mut rem_old: usize = 0;
    let mut rem_new: usize = 0;
    for (idx, &line) in normalized.iter().enumerate() {
        if rem_old > 0 || rem_new > 0 {
            if line.starts_with('+') {
                rem_new = rem_new.saturating_sub(1);
            } else if line.starts_with('-') {
                rem_old = rem_old.saturating_sub(1);
            } else if line.starts_with(' ') || line.is_empty() {
                rem_old = rem_old.saturating_sub(1);
                rem_new = rem_new.saturating_sub(1);
            } else if line.starts_with('\\') {
                // `\ No newline at end of file` 不消耗旧/新行配额
            } else if let Some((o, n)) = parse_hunk_header_counts(line) {
                rem_old = o;
                rem_new = n;
            }
            continue;
        }
        if let Some((o, n)) = parse_hunk_header_counts(line) {
            rem_old = o;
            rem_new = n;
            continue;
        }
        if line.starts_with("--- ")
            && normalized
                .get(idx + 1)
                .is_some_and(|next| next.starts_with("+++ "))
        {
            plain_starts.push(idx);
        }
    }
    for (pos, &start) in plain_starts.iter().enumerate() {
        let end = plain_starts
            .get(pos + 1)
            .copied()
            .unwrap_or(normalized.len());
        if let Some(entry) = parse_file_block(&normalized[start..end]) {
            entries.push(entry);
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::parse_unified_diff;

    #[test]
    fn parses_added_modified_deleted_and_renamed_files() {
        let raw = "\
diff --git a/src/new.rs b/src/new.rs
new file mode 100644
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1,2 @@
+pub fn ok() {}
+pub fn hi() {}
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,2 @@
-let x = 1;
+let x = 2;
 let y = 3;
diff --git a/src/removed.rs b/src/removed.rs
deleted file mode 100644
--- a/src/removed.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn dead_one() {}
-fn dead_two() {}
diff --git a/src/old.rs b/src/moved.rs
similarity index 100%
rename from src/old.rs
rename to src/moved.rs
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 4);

        assert_eq!(files[0].status, "added");
        assert_eq!(files[0].path, "src/new.rs");
        assert_eq!(files[0].old_path, None);
        assert_eq!((files[0].additions, files[0].deletions), (2, 0));

        assert_eq!(files[1].status, "modified");
        assert_eq!(files[1].path, "src/a.rs");
        assert_eq!(files[1].old_path, None);
        assert_eq!((files[1].additions, files[1].deletions), (1, 1));

        assert_eq!(files[2].status, "deleted");
        assert_eq!(files[2].path, "src/removed.rs");
        assert_eq!(files[2].old_path, None);
        assert_eq!((files[2].additions, files[2].deletions), (0, 2));

        assert_eq!(files[3].status, "renamed");
        assert_eq!(files[3].old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(files[3].path, "src/moved.rs");
        assert_eq!((files[3].additions, files[3].deletions), (0, 0));
    }

    #[test]
    fn skips_header_markers_and_handles_empty_or_crlf_input() {
        assert!(parse_unified_diff("").is_empty());
        assert!(parse_unified_diff("   \n\t\r\n").is_empty());

        let raw = "diff --git a/src/lib.rs b/src/lib.rs\r\n\
--- a/src/lib.rs\r\n\
+++ b/src/lib.rs\r\n\
@@ -1,3 +1,4 @@\r\n\
 // +++ not a header\r\n\
-old\r\n\
+new\r\n\
+++plus_prefixed_line\r\n\
\\ No newline at end of file\r\n";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, "modified");
        assert_eq!(files[0].path, "src/lib.rs");
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[0].deletions, 1);
        assert!(files[0].unified_diff.contains("@@ -1,3 +1,4 @@"));
    }

    #[test]
    fn detects_added_and_deleted_by_dev_null_without_mode_lines() {
        let raw = "\
diff --git a/foo.txt b/foo.txt
--- /dev/null
+++ b/foo.txt
@@ -0,0 +1 @@
+hello
diff --git a/bar.txt b/bar.txt
--- a/bar.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].status, "added");
        assert_eq!(files[0].path, "foo.txt");
        assert_eq!(files[1].status, "deleted");
        assert_eq!(files[1].path, "bar.txt");
    }

    #[test]
    fn parses_plain_unified_diff_without_git_header() {
        let raw = "\
--- a/plain.rs\t2027-01-01 00:00:00
+++ b/plain.rs\t2027-01-02 00:00:00
@@ -1,1 +1,2 @@
-old();
+new_one();
+new_two();
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, "modified");
        assert_eq!(files[0].path, "plain.rs");
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
    }

    #[test]
    fn decodes_git_octal_utf8_and_escaped_quoted_paths() {
        let raw = "\
diff --git \"a/docs/\\344\\270\\255\\346\\226\\207.md\" \"b/docs/\\344\\270\\255\\346\\226\\207.md\"
--- \"a/docs/\\344\\270\\255\\346\\226\\207.md\"
+++ \"b/docs/\\344\\270\\255\\346\\226\\207.md\"
@@ -1 +1 @@
-旧标题
+新标题
diff --git \"a/foo\\\"bar\\\\baz.rs\" \"b/foo\\\"bar\\\\baz.rs\"
--- \"a/foo\\\"bar\\\\baz.rs\"
+++ \"b/foo\\\"bar\\\\baz.rs\"
@@ -1 +1 @@
-a
+b
diff --git \"a/dir with spaces/file\\tname.txt\" \"b/dir with spaces/file\\tname.txt\"
--- \"a/dir with spaces/file\\tname.txt\"
+++ \"b/dir with spaces/file\\tname.txt\"
@@ -1 +1 @@
-x
+y
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "docs/中文.md");
        assert_eq!(files[1].path, "foo\"bar\\baz.rs");
        assert_eq!(files[2].path, "dir with spaces/file\tname.txt");
    }

    #[test]
    fn plain_unified_diff_never_splits_on_divider_lines_inside_hunk() {
        let raw = "\
--- a/doc.md
+++ b/doc.md
@@ -1,4 +1,4 @@
 top
--- divider
+++ divider
- -- divider
+ ++ divider
 bottom
--- a/next.rs
+++ b/next.rs
@@ -1 +1 @@
-old
+new
";
        let files = parse_unified_diff(raw);
        assert_eq!(files.len(), 2, "hunk 内的 --- / +++ 行绝不能把单文件误切为多文件");
        assert_eq!(files[0].path, "doc.md");
        assert_eq!((files[0].additions, files[0].deletions), (2, 2));
        assert_eq!(files[1].path, "next.rs");
        assert_eq!((files[1].additions, files[1].deletions), (1, 1));
    }
}

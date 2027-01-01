//! 外部日志文件增量游标、截断检测与透明 `.zst` / 多帧 `.zstd` 解压读取器。

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::model::{FileCursor, UsageError};

/// 校验文件是否被截断或重写时，取 `offset` 之前的尾部窗口字节数（4 KiB）。
pub const TAIL_BYTES: usize = 4096;

/// 单行最大缓冲上限（16 MiB），超长行将被流式跳过直至下一个换行符，避免 OOM。
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// 单个非流式 JSON 文件大小保护上限（32 MiB）。
pub const MAX_JSON_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// 单个 `.zst` / `.zstd` 日志最大允许解压字节数（1 GiB），防止压缩炸弹。
pub const MAX_ZSTD_INFLATED_BYTES: u64 = 1024 * 1024 * 1024;

const ZSTD_MAGIC: u32 = 0xFD2F_B528;
const SKIPPABLE_MAGIC_MIN: u32 = 0x184D_2A50;
const SKIPPABLE_MAGIC_MAX: u32 = 0x184D_2A5F;

/// 一次增量读取的结果快照，供解析器生成新游标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementalReadResult {
    pub size_bytes: u64,
    pub mtime_ns: i64,
    pub offset_bytes: u64,
    pub tail_hash: Option<u64>,
    /// 是否基于上次游标断点续读；若首次读取或文件截断回退则为 `false`。
    pub resumed: bool,
    /// 是否因达到最大解压上限而提前截断。
    pub truncated_at_limit: bool,
}

/// 获取文件的 `(size_bytes, mtime_ns)` 指纹。
pub fn file_fingerprint(path: &Path) -> Result<(u64, i64), UsageError> {
    let meta = fs::metadata(path)?;
    let size = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    Ok((size, mtime_ns))
}

/// 将纳秒修改时间换算为毫秒时间戳（用作日志缺省时间兜底）。
#[inline]
pub fn mtime_ns_to_ms(mtime_ns: i64) -> i64 {
    mtime_ns / 1_000_000
}

/// 判断文件相对上次游标是否完全未变化。
#[inline]
pub fn is_unchanged(prev: Option<&FileCursor>, size_bytes: u64, mtime_ns: i64) -> bool {
    prev.is_some_and(|c| c.size_bytes == size_bytes && c.mtime_ns == mtime_ns)
}

/// 计算字节切片的 BLAKE3 64 位截断哈希；空切片返回 `None`。
pub fn compute_tail_hash_from_slice(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let digest = blake3::hash(bytes);
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest.as_bytes()[..8]);
    Some(u64::from_le_bytes(head))
}

/// 计算文件在 `offset` 之前最多 `TAIL_BYTES` 字节的 BLAKE3 64 位截断哈希。
pub fn compute_tail_hash_from_file(file: &mut File, offset: u64) -> Result<Option<u64>, UsageError> {
    if offset == 0 {
        return Ok(None);
    }
    let start = offset.saturating_sub(TAIL_BYTES as u64);
    let len = (offset - start) as usize;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled != len {
        return Ok(None);
    }
    Ok(compute_tail_hash_from_slice(&buf))
}

/// 判定普通文件的续读起始偏移：
/// 若文件长度小于旧偏移，或 `offset` 前 4 KiB 尾部哈希失配（说明日志被截断或重写），
/// 自动回退至 `0` 从头重读。
pub fn resolve_resume_offset(
    file: &mut File,
    file_len: u64,
    prev: Option<&FileCursor>,
) -> Result<u64, UsageError> {
    let Some(cursor) = prev else {
        return Ok(0);
    };
    if cursor.offset_bytes == 0 || cursor.offset_bytes > file_len {
        return Ok(0);
    }
    let Some(expected_hash) = cursor.tail_hash else {
        return Ok(0);
    };
    let actual_hash = compute_tail_hash_from_file(file, cursor.offset_bytes)?;
    if actual_hash == Some(expected_hash) {
        Ok(cursor.offset_bytes)
    } else {
        Ok(0)
    }
}

/// 滚动记录最近 `TAIL_BYTES` 字节的环形窗口，用于在流式解压时单趟生成 `tail_hash`。
struct RollingTail {
    buf: VecDeque<u8>,
    cap: usize,
}

impl RollingTail {
    fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap),
            cap,
        }
    }

    fn push_slice(&mut self, data: &[u8]) {
        if data.is_empty() || self.cap == 0 {
            return;
        }
        if data.len() >= self.cap {
            self.buf.clear();
            self.buf
                .extend(data[data.len() - self.cap..].iter().copied());
            return;
        }
        let overflow = self.buf.len().saturating_add(data.len()).saturating_sub(self.cap);
        for _ in 0..overflow {
            self.buf.pop_front();
        }
        self.buf.extend(data.iter().copied());
    }

    fn hash(&self) -> Option<u64> {
        if self.buf.is_empty() {
            return None;
        }
        let mut hasher = blake3::Hasher::new();
        let (a, b) = self.buf.as_slices();
        hasher.update(a);
        hasher.update(b);
        let digest = hasher.finalize();
        let mut head = [0u8; 8];
        head.copy_from_slice(&digest.as_bytes()[..8]);
        Some(u64::from_le_bytes(head))
    }
}

/// 增量逐行读取 JSONL 日志文件，自动透明支持普通 `.jsonl` 与 `.zst` / `.zstd` 压缩流。
///
/// - 普通文件直接 seek 到校验通过的断点；
/// - 压缩文件通过 `zstd::Decoder` 流式解压（支持单帧与多帧拼接流），校验旧断点尾部哈希后跳过已读前缀；
/// - 单行超过 `MAX_LINE_BYTES` 时自动丢弃并跳到下一个换行符；
/// - 对 EOF 处缺少换行符的残缺行，仅当其本身已是完整 JSON 对象时消费，否则留待下次追加完整后再读。
pub fn read_jsonl_lines_incremental<F>(
    path: &Path,
    prev: Option<&FileCursor>,
    mut on_line: F,
) -> Result<IncrementalReadResult, UsageError>
where
    F: FnMut(&str, u64),
{
    let (size_bytes, mtime_ns) = file_fingerprint(path)?;
    let is_zst = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zst") || e.eq_ignore_ascii_case("zstd"));

    if is_zst {
        read_zstd_stream_incremental(path, size_bytes, mtime_ns, prev, &mut on_line)
    } else {
        read_plain_jsonl_incremental(path, size_bytes, mtime_ns, prev, &mut on_line)
    }
}

fn read_plain_jsonl_incremental<F>(
    path: &Path,
    size_bytes: u64,
    mtime_ns: i64,
    prev: Option<&FileCursor>,
    on_line: &mut F,
) -> Result<IncrementalReadResult, UsageError>
where
    F: FnMut(&str, u64),
{
    let mut file = File::open(path)?;
    let start = resolve_resume_offset(&mut file, size_bytes, prev)?;
    let resumed = start > 0;
    file.seek(SeekFrom::Start(start))?;

    let mut remaining = size_bytes.saturating_sub(start);
    let mut offset = start;
    let mut chunk = vec![0u8; 64 * 1024];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut skipping = false;

    while remaining > 0 {
        let to_read = (remaining as usize).min(chunk.len());
        let n = file.read(&mut chunk[..to_read])?;
        if n == 0 {
            break;
        }
        remaining = remaining.saturating_sub(n as u64);
        let data = &chunk[..n];
        let mut from = 0usize;

        while from < data.len() {
            if let Some(rel_nl) = data[from..].iter().position(|&b| b == b'\n') {
                let nl_pos = from + rel_nl;
                if skipping {
                    offset += (nl_pos - from + 1) as u64;
                    skipping = false;
                } else {
                    let piece = &data[from..nl_pos];
                    let total_len = line_buf.len() + piece.len();
                    let next_offset = offset + (total_len as u64) + 1;
                    if total_len > 0 && total_len <= MAX_LINE_BYTES {
                        if line_buf.is_empty() {
                            emit_line_bytes(piece, next_offset, on_line);
                        } else {
                            line_buf.extend_from_slice(piece);
                            emit_line_bytes(&line_buf, next_offset, on_line);
                            line_buf.clear();
                        }
                    } else {
                        line_buf.clear();
                    }
                    offset = next_offset;
                }
                from = nl_pos + 1;
            } else {
                let piece = &data[from..];
                if skipping {
                    offset += piece.len() as u64;
                } else if line_buf.len() + piece.len() > MAX_LINE_BYTES {
                    offset += (line_buf.len() + piece.len()) as u64;
                    line_buf.clear();
                    skipping = true;
                } else {
                    line_buf.extend_from_slice(piece);
                }
                break;
            }
        }
    }

    // 处理 EOF 处无换行符的最后一行：仅当是完整合法 JSON 时消费，半写行留待下次扫描。
    if !skipping && !line_buf.is_empty() {
        let trimmed = trim_cr(&line_buf);
        if !trimmed.is_empty() && serde_json::from_slice::<serde_json::Value>(trimmed).is_ok() {
            let next_offset = offset + (line_buf.len() as u64);
            emit_line_bytes(&line_buf, next_offset, on_line);
            offset = next_offset;
        }
    }

    let tail_hash = compute_tail_hash_from_file(&mut file, offset)?;
    Ok(IncrementalReadResult {
        size_bytes,
        mtime_ns,
        offset_bytes: offset,
        tail_hash,
        resumed,
        truncated_at_limit: false,
    })
}

fn read_zstd_stream_incremental<F>(
    path: &Path,
    size_bytes: u64,
    mtime_ns: i64,
    prev: Option<&FileCursor>,
    on_line: &mut F,
) -> Result<IncrementalReadResult, UsageError>
where
    F: FnMut(&str, u64),
{
    let try_resume = prev.and_then(|c| {
        if c.offset_bytes > 0 {
            c.tail_hash.map(|h| (c.offset_bytes, h))
        } else {
            None
        }
    });

    if let Some((resume_at, expected_hash)) = try_resume {
        match stream_zstd_pass(path, Some((resume_at, expected_hash)), on_line)? {
            Some((offset, tail_hash, truncated)) => {
                return Ok(IncrementalReadResult {
                    size_bytes,
                    mtime_ns,
                    offset_bytes: offset,
                    tail_hash,
                    resumed: true,
                    truncated_at_limit: truncated,
                });
            }
            None => {
                // 断点尾部哈希失配或文件变短，回退从 0 全量解压。
            }
        }
    }

    let (offset, tail_hash, truncated) = stream_zstd_pass(path, None, on_line)?
        .expect("从 0 解压不会因断点校验失败返回 None");
    Ok(IncrementalReadResult {
        size_bytes,
        mtime_ns,
        offset_bytes: offset,
        tail_hash,
        resumed: false,
        truncated_at_limit: truncated,
    })
}

/// 单趟流式解压 `.zst` 文件；当 `resume_check` 校验失败时返回 `Ok(None)` 通知调用方回退从 0 重读。
fn stream_zstd_pass<F>(
    path: &Path,
    resume_check: Option<(u64, u64)>,
    on_line: &mut F,
) -> Result<Option<(u64, Option<u64>, bool)>, UsageError>
where
    F: FnMut(&str, u64),
{
    let file = File::open(path)?;
    let mut decoder = zstd::stream::read::Decoder::new(BufReader::new(file))?;

    let skip_target = resume_check.map(|(off, _)| off).unwrap_or(0);
    let mut verified_resume = resume_check.is_none();

    let mut inflated_pos: u64 = 0;
    let mut committed_offset: u64 = 0;
    let mut committed_tail = RollingTail::new(TAIL_BYTES);
    let mut skip_tail = RollingTail::new(TAIL_BYTES);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut skipping = false;
    let mut truncated_at_limit = false;

    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = decoder.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let allowed = MAX_ZSTD_INFLATED_BYTES.saturating_sub(inflated_pos);
        if allowed == 0 {
            truncated_at_limit = true;
            break;
        }
        let take = (n as u64).min(allowed) as usize;
        if take < n {
            truncated_at_limit = true;
        }
        let data = &buf[..take];
        let mut idx = 0usize;

        // 跳过断点前字节并校验尾部哈希。
        if !verified_resume {
            let need = (skip_target - inflated_pos) as usize;
            if data.len() < need {
                skip_tail.push_slice(data);
                inflated_pos += data.len() as u64;
                if truncated_at_limit {
                    break;
                }
                continue;
            }
            skip_tail.push_slice(&data[..need]);
            inflated_pos += need as u64;
            idx = need;
            let expected = resume_check.map(|(_, h)| h);
            if skip_tail.hash() != expected {
                return Ok(None);
            }
            verified_resume = true;
            committed_offset = skip_target;
            committed_tail = RollingTail::new(TAIL_BYTES);
            let (a, b) = skip_tail.buf.as_slices();
            committed_tail.push_slice(a);
            committed_tail.push_slice(b);
        }

        // 处理断点之后的解压字节。
        let slice = &data[idx..];
        inflated_pos += slice.len() as u64;
        let mut from = 0usize;
        while from < slice.len() {
            if let Some(rel_nl) = slice[from..].iter().position(|&b| b == b'\n') {
                let nl_pos = from + rel_nl;
                let piece_with_nl = &slice[from..=nl_pos];
                if skipping {
                    committed_offset += piece_with_nl.len() as u64;
                    committed_tail.push_slice(piece_with_nl);
                    skipping = false;
                } else {
                    let piece = &slice[from..nl_pos];
                    let total_len = line_buf.len() + piece.len();
                    let next_offset = committed_offset + (total_len as u64) + 1;
                    if total_len > 0 && total_len <= MAX_LINE_BYTES {
                        if line_buf.is_empty() {
                            emit_line_bytes(piece, next_offset, on_line);
                        } else {
                            line_buf.extend_from_slice(piece);
                            emit_line_bytes(&line_buf, next_offset, on_line);
                            committed_tail.push_slice(&line_buf);
                            committed_tail.push_slice(b"\n");
                            line_buf.clear();
                            committed_offset = next_offset;
                            from = nl_pos + 1;
                            continue;
                        }
                    } else {
                        committed_tail.push_slice(&line_buf);
                        line_buf.clear();
                    }
                    committed_tail.push_slice(piece_with_nl);
                    committed_offset = next_offset;
                }
                from = nl_pos + 1;
            } else {
                let piece = &slice[from..];
                if skipping {
                    committed_offset += piece.len() as u64;
                    committed_tail.push_slice(piece);
                } else if line_buf.len() + piece.len() > MAX_LINE_BYTES {
                    committed_tail.push_slice(&line_buf);
                    committed_tail.push_slice(piece);
                    committed_offset += (line_buf.len() + piece.len()) as u64;
                    line_buf.clear();
                    skipping = true;
                } else {
                    line_buf.extend_from_slice(piece);
                }
                break;
            }
        }

        if truncated_at_limit {
            break;
        }
    }

    if !verified_resume {
        return Ok(None);
    }

    // 处理压缩流末尾无换行符的完整 JSON 行。
    if !skipping && !line_buf.is_empty() && !truncated_at_limit {
        let trimmed = trim_cr(&line_buf);
        if !trimmed.is_empty() && serde_json::from_slice::<serde_json::Value>(trimmed).is_ok() {
            let next_offset = committed_offset + (line_buf.len() as u64);
            emit_line_bytes(&line_buf, next_offset, on_line);
            committed_tail.push_slice(&line_buf);
            committed_offset = next_offset;
        }
    }

    Ok(Some((committed_offset, committed_tail.hash(), truncated_at_limit)))
}

/// 扫描多帧拼接 RFC 8878 `.zstd` 缓冲区中的完整帧边界 `[start, end)`。
/// 返回 `(完整帧区间列表, 起点帧魔数是否合法)`；遇到尾部残缺帧时安全停止不报错。
pub fn scan_zstd_frames(buffer: &[u8]) -> (Vec<(usize, usize)>, bool) {
    let mut frames = Vec::new();
    if buffer.is_empty() {
        return (frames, true);
    }
    if buffer.len() < 4 {
        return (frames, false);
    }
    let first_magic = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);
    let is_valid_magic = |m: u32| {
        m == ZSTD_MAGIC || (SKIPPABLE_MAGIC_MIN..=SKIPPABLE_MAGIC_MAX).contains(&m)
    };
    if !is_valid_magic(first_magic) {
        return (frames, false);
    }

    let mut offset = 0usize;
    while offset < buffer.len() {
        let start = offset;
        if buffer.len() - offset < 4 {
            break;
        }
        let magic = u32::from_le_bytes([
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ]);
        offset += 4;

        // Skippable frame：4 字节魔数 + 4 字节长度 + 载荷。
        if (SKIPPABLE_MAGIC_MIN..=SKIPPABLE_MAGIC_MAX).contains(&magic) {
            if buffer.len() - offset < 4 {
                break;
            }
            let skip_size = u32::from_le_bytes([
                buffer[offset],
                buffer[offset + 1],
                buffer[offset + 2],
                buffer[offset + 3],
            ]) as usize;
            offset += 4;
            if buffer.len() - offset < skip_size {
                break;
            }
            offset += skip_size;
            continue;
        }

        if magic != ZSTD_MAGIC {
            break;
        }
        if offset >= buffer.len() {
            break;
        }
        let descriptor = buffer[offset];
        offset += 1;
        // 保留位 bit 3 与 bit 4 必须为 0。
        if (descriptor & 0x18) != 0 {
            break;
        }

        let content_size_flag = descriptor >> 6;
        let single_segment = (descriptor & 0x20) != 0;
        let has_checksum = (descriptor & 0x04) != 0;
        let dict_flag = descriptor & 0x03;
        let dict_bytes: usize = if dict_flag == 3 { 4 } else { dict_flag as usize };
        let content_size_bytes: usize = if content_size_flag == 0 {
            usize::from(single_segment)
        } else {
            1usize << content_size_flag
        };
        let window_bytes: usize = usize::from(!single_segment);
        let header_tail = window_bytes + dict_bytes + content_size_bytes;
        if buffer.len() - offset < header_tail {
            break;
        }
        offset += header_tail;

        let mut complete = false;
        loop {
            if buffer.len() - offset < 3 {
                break;
            }
            let block_header = (buffer[offset] as u32)
                | ((buffer[offset + 1] as u32) << 8)
                | ((buffer[offset + 2] as u32) << 16);
            offset += 3;
            let last_block = (block_header & 1) != 0;
            let block_type = (block_header >> 1) & 3;
            let block_size = (block_header >> 3) as usize;
            if block_type == 3 {
                break; // 保留块类型
            }
            let payload_bytes = if block_type == 1 { 1 } else { block_size };
            if buffer.len() - offset < payload_bytes {
                break;
            }
            offset += payload_bytes;
            if last_block {
                if has_checksum {
                    if buffer.len() - offset < 4 {
                        break;
                    }
                    offset += 4;
                }
                complete = true;
                break;
            }
        }
        if !complete {
            break;
        }
        frames.push((start, offset));
    }

    (frames, true)
}

/// 针对多帧拼接追加写入的 `.jsonl.zstd` 日志执行按压缩帧偏移的增量读取。
/// 若上次偏移处不再是合法帧边界（文件被重写或截断），自动回退至 `0` 重读。
pub fn read_zstd_frames_incremental<F>(
    path: &Path,
    prev: Option<&FileCursor>,
    mut on_line: F,
) -> Result<IncrementalReadResult, UsageError>
where
    F: FnMut(&str, u64),
{
    let (size_bytes, mtime_ns) = file_fingerprint(path)?;
    let mut start = prev
        .map(|c| c.offset_bytes)
        .filter(|&off| off > 0 && off <= size_bytes)
        .unwrap_or(0);
    let mut resumed = start > 0;

    let read_tail = |from: u64| -> Result<Vec<u8>, UsageError> {
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(from))?;
        let len = size_bytes.saturating_sub(from) as usize;
        let mut buf = vec![0u8; len];
        let mut filled = 0usize;
        while filled < len {
            let n = f.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(buf)
    };

    let mut tail = read_tail(start)?;
    let (mut frames, boundary_ok) = scan_zstd_frames(&tail);
    if !boundary_ok && start > 0 {
        start = 0;
        resumed = false;
        tail = read_tail(0)?;
        let (retry_frames, _) = scan_zstd_frames(&tail);
        frames = retry_frames;
    }

    let mut next_offset = start;
    let mut total_inflated: u64 = 0;
    let mut truncated_at_limit = false;

    for (f_start, f_end) in frames {
        let frame_slice = &tail[f_start..f_end];
        let decoder = zstd::stream::read::Decoder::new(frame_slice)?;
        let allow = MAX_ZSTD_INFLATED_BYTES.saturating_sub(total_inflated);
        if allow == 0 {
            truncated_at_limit = true;
            break;
        }
        let mut out = Vec::new();
        decoder.take(allow).read_to_end(&mut out)?;
        total_inflated = total_inflated.saturating_add(out.len() as u64);
        let frame_abs_end = start + (f_end as u64);
        if let Ok(text) = std::str::from_utf8(&out) {
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    on_line(trimmed, frame_abs_end);
                }
            }
        }
        next_offset = frame_abs_end;
    }

    Ok(IncrementalReadResult {
        size_bytes,
        mtime_ns,
        offset_bytes: next_offset,
        tail_hash: None,
        resumed,
        truncated_at_limit,
    })
}

/// 读取单个非流式 JSON 文件，超过 `max_bytes`（默认 32 MiB）时安全跳过并返回 `Ok(None)`。
pub fn read_json_file_guarded(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<(String, u64, i64)>, UsageError> {
    let (size_bytes, mtime_ns) = file_fingerprint(path)?;
    if size_bytes > max_bytes {
        return Ok(None);
    }
    let content = fs::read_to_string(path)?;
    Ok(Some((content, size_bytes, mtime_ns)))
}

fn trim_cr(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn emit_line_bytes<F>(raw: &[u8], end_offset: u64, on_line: &mut F)
where
    F: FnMut(&str, u64),
{
    let cleaned = trim_cr(raw);
    if cleaned.is_empty() {
        return;
    }
    if let Ok(text) = std::str::from_utf8(cleaned) {
        on_line(text, end_offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn make_cursor(res: &IncrementalReadResult) -> FileCursor {
        FileCursor {
            cursor_id: "test".to_string(),
            runtime_id: "claude-code".to_string(),
            size_bytes: res.size_bytes,
            mtime_ns: res.mtime_ns,
            offset_bytes: res.offset_bytes,
            tail_hash: res.tail_hash,
            state_json: None,
            seen_at_ms: 0,
        }
    }

    #[test]
    fn incremental_read_append_and_truncation_reset() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("session.jsonl");
        fs::write(&file, "{\"n\":1}\n{\"n\":2}\n").unwrap();

        let mut lines = Vec::new();
        let r1 = read_jsonl_lines_incremental(&file, None, |l, _| lines.push(l.to_string()))
            .unwrap();
        assert!(!r1.resumed);
        assert_eq!(lines, vec!["{\"n\":1}", "{\"n\":2}"]);

        // 追加一行后仅读取增量部分。
        {
            let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
            writeln!(f, "{{\"n\":3}}").unwrap();
        }
        let c1 = make_cursor(&r1);
        let mut lines2 = Vec::new();
        let r2 = read_jsonl_lines_incremental(&file, Some(&c1), |l, _| lines2.push(l.to_string()))
            .unwrap();
        assert!(r2.resumed);
        assert_eq!(lines2, vec!["{\"n\":3}"]);

        // 文件被重写（内容变短或头部变化）时自动回退从 0 重读。
        fs::write(&file, "{\"n\":99}\n").unwrap();
        let c2 = make_cursor(&r2);
        let mut lines3 = Vec::new();
        let r3 = read_jsonl_lines_incremental(&file, Some(&c2), |l, _| lines3.push(l.to_string()))
            .unwrap();
        assert!(!r3.resumed);
        assert_eq!(lines3, vec!["{\"n\":99}"]);
    }

    #[test]
    fn zstd_stream_and_multiframe_incremental_read() {
        let dir = TempDir::new().unwrap();

        // 1. 单帧 .zst（Codex 归档场景：与未压缩游标偏移衔接）。
        let zst_file = dir.path().join("rollout.jsonl.zst");
        let payload1 = b"{\"a\":1}\n{\"a\":2}\n";
        let compressed1 = zstd::stream::encode_all(&payload1[..], 1).unwrap();
        fs::write(&zst_file, &compressed1).unwrap();

        let mut lines = Vec::new();
        let r1 = read_jsonl_lines_incremental(&zst_file, None, |l, _| lines.push(l.to_string()))
            .unwrap();
        assert_eq!(lines, vec!["{\"a\":1}", "{\"a\":2}"]);
        assert!(r1.tail_hash.is_some());

        // 追加新行重新压缩后，能够基于解压字节偏移与 tail_hash 断点续读。
        let payload2 = b"{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n";
        let compressed2 = zstd::stream::encode_all(&payload2[..], 1).unwrap();
        fs::write(&zst_file, &compressed2).unwrap();
        let c1 = make_cursor(&r1);
        let mut lines2 = Vec::new();
        let r2 =
            read_jsonl_lines_incremental(&zst_file, Some(&c1), |l, _| lines2.push(l.to_string()))
                .unwrap();
        assert!(r2.resumed);
        assert_eq!(lines2, vec!["{\"a\":3}"]);

        // 2. 多帧拼接 .jsonl.zstd（DSH 场景：逐帧增量 + 忽略尾部残缺帧）。
        let mf_file = dir.path().join("session.1.jsonl.zstd");
        let frame1 = zstd::stream::encode_all(&b"{\"e\":1}\n"[..], 1).unwrap();
        let frame2 = zstd::stream::encode_all(&b"{\"e\":2}\n"[..], 1).unwrap();
        let mut combined = frame1.clone();
        // 先写入 frame1 + 残缺的 frame2 前半段。
        let split_at = frame2.len() / 2;
        combined.extend_from_slice(&frame2[..split_at]);
        fs::write(&mf_file, &combined).unwrap();

        let mut mf_lines1 = Vec::new();
        let mr1 = read_zstd_frames_incremental(&mf_file, None, |l, _| {
            mf_lines1.push(l.to_string())
        })
        .unwrap();
        assert_eq!(mf_lines1, vec!["{\"e\":1}"]);
        assert_eq!(mr1.offset_bytes, frame1.len() as u64);

        // 补齐 frame2 剩余字节后，仅读取 frame2。
        {
            let mut f = fs::OpenOptions::new().append(true).open(&mf_file).unwrap();
            f.write_all(&frame2[split_at..]).unwrap();
        }
        let mc1 = make_cursor(&mr1);
        let mut mf_lines2 = Vec::new();
        let mr2 = read_zstd_frames_incremental(&mf_file, Some(&mc1), |l, _| {
            mf_lines2.push(l.to_string())
        })
        .unwrap();
        assert!(mr2.resumed);
        assert_eq!(mf_lines2, vec!["{\"e\":2}"]);
        assert_eq!(mr2.offset_bytes, (frame1.len() + frame2.len()) as u64);
    }

    #[test]
    fn json_file_size_guard_skips_oversized() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("big.json");
        fs::write(&file, "{\"ok\":true}").unwrap();
        // 超过阈值返回 None。
        assert!(read_json_file_guarded(&file, 4).unwrap().is_none());
        // 未超过阈值正常返回内容。
        let res = read_json_file_guarded(&file, 1024).unwrap().unwrap();
        assert_eq!(res.0, "{\"ok\":true}");
    }
}

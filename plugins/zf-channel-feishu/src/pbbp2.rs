//! 飞书 WebSocket 长连接 `pbbp2.Frame` Protobuf 线协议纯 Rust 编解码器（零 `protoc` 依赖）。
//!
//! 协议字段定义与飞书官方 Go/Python/Node SDK 保持一致：
//! ```proto
//! message Header { string key = 1; string value = 2; }
//! message Frame {
//!   uint64 SeqID = 1;
//!   uint64 LogID = 2;
//!   int32 service = 3;
//!   int32 method = 4;            // 0 = control (ping/pong), 1 = data (event/card)
//!   repeated Header headers = 5;
//!   string payload_encoding = 6;
//!   string payload_type = 7;
//!   bytes payload = 8;
//!   string LogIDNew = 9;
//! }
//! ```

/// 控制帧 / 数据帧方法常量。
pub const METHOD_CONTROL: i32 = 0;
pub const METHOD_DATA: i32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameHeader {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub seq_id: u64,
    pub log_id: u64,
    pub service: i32,
    pub method: i32,
    pub headers: Vec<FrameHeader>,
    pub payload_encoding: String,
    pub payload_type: String,
    pub payload: Vec<u8>,
    pub log_id_new: String,
}

impl Frame {
    /// 查找指定 header 值。
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }

    /// 构造心跳 ping 控制帧。
    pub fn ping(service_id: i32, seq_id: u64) -> Self {
        Self {
            seq_id,
            log_id: 0,
            service: service_id,
            method: METHOD_CONTROL,
            headers: vec![FrameHeader {
                key: "type".into(),
                value: "ping".into(),
            }],
            payload_encoding: String::new(),
            payload_type: String::new(),
            payload: Vec::new(),
            log_id_new: String::new(),
        }
    }

    /// 针对入站数据帧构造标准 ACK 响应帧。
    pub fn ack_ok(&self, biz_data_json: Option<&str>) -> Self {
        let mut resp_payload = serde_json::json!({
            "code": 200,
        });
        if let Some(data_str) = biz_data_json {
            resp_payload["data"] = serde_json::Value::String(data_str.to_string());
        }
        let mut headers = self.headers.clone();
        headers.push(FrameHeader {
            key: "biz_rt".into(),
            value: "0".into(),
        });
        Self {
            seq_id: self.seq_id,
            log_id: self.log_id,
            service: self.service,
            method: self.method,
            headers,
            payload_encoding: String::new(),
            payload_type: String::new(),
            payload: serde_json::to_vec(&resp_payload).unwrap_or_default(),
            log_id_new: self.log_id_new.clone(),
        }
    }

    /// 编码为 Protobuf 二进制帧。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.payload.len());
        write_varint_field(&mut out, 1, self.seq_id);
        write_varint_field(&mut out, 2, self.log_id);
        if self.service != 0 {
            write_varint_field(&mut out, 3, self.service as i64 as u64);
        }
        write_varint_field(&mut out, 4, self.method as i64 as u64);
        for h in &self.headers {
            let mut hbuf = Vec::new();
            write_bytes_field(&mut hbuf, 1, h.key.as_bytes());
            write_bytes_field(&mut hbuf, 2, h.value.as_bytes());
            write_bytes_field(&mut out, 5, &hbuf);
        }
        if !self.payload_encoding.is_empty() {
            write_bytes_field(&mut out, 6, self.payload_encoding.as_bytes());
        }
        if !self.payload_type.is_empty() {
            write_bytes_field(&mut out, 7, self.payload_type.as_bytes());
        }
        if !self.payload.is_empty() {
            write_bytes_field(&mut out, 8, &self.payload);
        }
        if !self.log_id_new.is_empty() {
            write_bytes_field(&mut out, 9, self.log_id_new.as_bytes());
        }
        out
    }

    /// 从 Protobuf 二进制字节流解码帧。
    pub fn decode(mut data: &[u8]) -> Result<Self, String> {
        let mut frame = Frame::default();
        while !data.is_empty() {
            let tag = read_varint(&mut data)?;
            let field_num = tag >> 3;
            let wire_type = tag & 0x07;
            match (field_num, wire_type) {
                (1, 0) => frame.seq_id = read_varint(&mut data)?,
                (2, 0) => frame.log_id = read_varint(&mut data)?,
                (3, 0) => frame.service = read_varint(&mut data)? as i32,
                (4, 0) => frame.method = read_varint(&mut data)? as i32,
                (5, 2) => {
                    let hbytes = read_bytes(&mut data)?;
                    frame.headers.push(decode_header(hbytes)?);
                }
                (6, 2) => {
                    frame.payload_encoding =
                        String::from_utf8_lossy(read_bytes(&mut data)?).into_owned();
                }
                (7, 2) => {
                    frame.payload_type =
                        String::from_utf8_lossy(read_bytes(&mut data)?).into_owned();
                }
                (8, 2) => frame.payload = read_bytes(&mut data)?.to_vec(),
                (9, 2) => {
                    frame.log_id_new =
                        String::from_utf8_lossy(read_bytes(&mut data)?).into_owned();
                }
                (_, 0) => {
                    let _ = read_varint(&mut data)?;
                }
                (_, 2) => {
                    let _ = read_bytes(&mut data)?;
                }
                (_, 5) => skip_bytes(&mut data, 4)?,
                (_, 1) => skip_bytes(&mut data, 8)?,
                _ => return Err(format!("未知 Protobuf wire_type={wire_type} field={field_num}")),
            }
        }
        Ok(frame)
    }
}

fn decode_header(mut data: &[u8]) -> Result<FrameHeader, String> {
    let mut h = FrameHeader::default();
    while !data.is_empty() {
        let tag = read_varint(&mut data)?;
        match (tag >> 3, tag & 0x07) {
            (1, 2) => h.key = String::from_utf8_lossy(read_bytes(&mut data)?).into_owned(),
            (2, 2) => h.value = String::from_utf8_lossy(read_bytes(&mut data)?).into_owned(),
            (_, 0) => {
                let _ = read_varint(&mut data)?;
            }
            (_, 2) => {
                let _ = read_bytes(&mut data)?;
            }
            (_, 5) => skip_bytes(&mut data, 4)?,
            (_, 1) => skip_bytes(&mut data, 8)?,
            (_, wt) => return Err(format!("Header 未知 wire_type={wt}")),
        }
    }
    Ok(h)
}

fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        if (val & !0x7f) == 0 {
            out.push(val as u8);
            return;
        }
        out.push(((val & 0x7f) as u8) | 0x80);
        val >>= 7;
    }
}

fn write_varint_field(out: &mut Vec<u8>, field_num: u64, val: u64) {
    write_varint(out, field_num << 3);
    write_varint(out, val);
}

fn write_bytes_field(out: &mut Vec<u8>, field_num: u64, bytes: &[u8]) {
    write_varint(out, (field_num << 3) | 2);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn read_varint(data: &mut &[u8]) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let Some(&b) = data.first() else {
            return Err("Protobuf varint 数据意外截断".into());
        };
        *data = &data[1..];
        result |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err("Protobuf varint 溢出".into());
        }
    }
}

fn read_bytes<'a>(data: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let len = read_varint(data)? as usize;
    if data.len() < len {
        return Err("Protobuf length-delimited 字段数据截断".into());
    }
    let slice = &data[..len];
    *data = &data[len..];
    Ok(slice)
}

fn skip_bytes(data: &mut &[u8], n: usize) -> Result<(), String> {
    if data.len() < n {
        return Err("Protobuf 定长字段数据截断".into());
    }
    *data = &data[n..];
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_ping_and_data() {
        let ping = Frame::ping(7, 42);
        let enc = ping.encode();
        let dec = Frame::decode(&enc).unwrap();
        assert_eq!(dec, ping);
        assert_eq!(dec.header("type"), Some("ping"));

        let data_frame = Frame {
            seq_id: 99,
            log_id: 1001,
            service: 3,
            method: METHOD_DATA,
            headers: vec![
                FrameHeader {
                    key: "type".into(),
                    value: "event".into(),
                },
                FrameHeader {
                    key: "message_id".into(),
                    value: "om_abc".into(),
                },
            ],
            payload_encoding: "json".into(),
            payload_type: "event".into(),
            payload: br#"{"header":{"event_type":"im.message.receive_v1"}}"#.to_vec(),
            log_id_new: "log-new".into(),
        };
        let dec2 = Frame::decode(&data_frame.encode()).unwrap();
        assert_eq!(dec2, data_frame);

        let ack = data_frame.ack_ok(None);
        assert_eq!(ack.seq_id, 99);
        assert_eq!(ack.header("biz_rt"), Some("0"));
        let ack_json: serde_json::Value = serde_json::from_slice(&ack.payload).unwrap();
        assert_eq!(ack_json["code"], 200);
    }
}

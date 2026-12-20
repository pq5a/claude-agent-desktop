//! Server-sent-events parsing and assembly of streamed Messages API responses.

use serde_json::{json, Value};

use super::types::Usage;

/// One complete SSE event (an `event:` name plus its joined `data:` lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Incremental SSE parser. Feed it arbitrary byte chunks; it yields complete events.
/// Chunks may split lines or UTF-8 sequences anywhere.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=pos).collect();
            line.pop(); // '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            self.handle_line(&text, &mut events);
        }
        events
    }

    fn handle_line(&mut self, line: &str, events: &mut Vec<SseEvent>) {
        if line.is_empty() {
            if !self.data.is_empty() || !self.event.is_empty() {
                let event = SseEvent {
                    event: if self.event.is_empty() {
                        "message".to_string()
                    } else {
                        std::mem::take(&mut self.event)
                    },
                    data: self.data.join("\n"),
                };
                self.event.clear();
                self.data.clear();
                events.push(event);
            }
            return;
        }
        if line.starts_with(':') {
            return; // comment / keep-alive
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = value.to_string(),
            "data" => self.data.push(value.to_string()),
            _ => {}
        }
    }
}

/// A content block being assembled from stream deltas.
#[derive(Debug, Clone)]
enum Block {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        json: String,
    },
    Other,
}

/// Assembles a full message from stream events and reports text as it arrives.
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    blocks: Vec<Option<Block>>,
    pub stop_reason: Option<String>,
    pub usage: Usage,
}

/// Something the UI wants to know about while the stream is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamUpdate {
    Text(String),
}

impl StreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one SSE event. Returns an error for API `error` events.
    pub fn apply(&mut self, event: &SseEvent) -> Result<Option<StreamUpdate>, String> {
        let data: Value = if event.data.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&event.data)
                .map_err(|e| format!("Could not read the response stream: {e}"))?
        };
        let kind = data
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(event.event.as_str())
            .to_string();

        match kind.as_str() {
            "message_start" => {
                if let Some(usage) = data.pointer("/message/usage") {
                    self.absorb_usage(usage);
                }
                Ok(None)
            }
            "content_block_start" => {
                let index = index_of(&data);
                let block = data.get("content_block").cloned().unwrap_or(Value::Null);
                let parsed = match block.get("type").and_then(Value::as_str) {
                    Some("text") => Block::Text(
                        block
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    ),
                    Some("tool_use") => Block::ToolUse {
                        id: str_field(&block, "id"),
                        name: str_field(&block, "name"),
                        json: String::new(),
                    },
                    _ => Block::Other,
                };
                self.set_block(index, parsed);
                Ok(None)
            }
            "content_block_delta" => {
                let index = index_of(&data);
                let delta = data.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text = str_field(&delta, "text");
                        if let Some(Some(Block::Text(buf))) = self.blocks.get_mut(index) {
                            buf.push_str(&text);
                        }
                        Ok(Some(StreamUpdate::Text(text)))
                    }
                    Some("input_json_delta") => {
                        let partial = str_field(&delta, "partial_json");
                        if let Some(Some(Block::ToolUse { json, .. })) = self.blocks.get_mut(index)
                        {
                            json.push_str(&partial);
                        }
                        Ok(None)
                    }
                    _ => Ok(None),
                }
            }
            "message_delta" => {
                if let Some(reason) = data.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(reason.to_string());
                }
                if let Some(output) = data.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                    self.usage.output_tokens = output;
                }
                Ok(None)
            }
            "error" => {
                let message = data
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The API reported an error while streaming.");
                let kind = data
                    .pointer("/error/type")
                    .and_then(Value::as_str)
                    .unwrap_or("error");
                Err(format!("{kind}: {message}"))
            }
            _ => Ok(None), // content_block_stop, message_stop, ping, unknown
        }
    }

    fn absorb_usage(&mut self, usage: &Value) {
        let read = |key: &str| usage.get(key).and_then(Value::as_u64);
        if let Some(v) = read("input_tokens") {
            self.usage.input_tokens = v;
        }
        if let Some(v) = read("output_tokens") {
            self.usage.output_tokens = v;
        }
        if let Some(v) = read("cache_creation_input_tokens") {
            self.usage.cache_creation_input_tokens = v;
        }
        if let Some(v) = read("cache_read_input_tokens") {
            self.usage.cache_read_input_tokens = v;
        }
    }

    fn set_block(&mut self, index: usize, block: Block) {
        if self.blocks.len() <= index {
            self.blocks.resize(index + 1, None);
        }
        self.blocks[index] = Some(block);
    }

    /// Produces the assistant `content` array in the form the API expects back.
    pub fn content(&self) -> Vec<Value> {
        self.blocks
            .iter()
            .flatten()
            .filter_map(|block| match block {
                Block::Text(text) => Some(json!({"type": "text", "text": text})),
                Block::ToolUse { id, name, json } => {
                    let input: Value = if json.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(json).unwrap_or_else(|_| json!({}))
                    };
                    Some(json!({"type": "tool_use", "id": id, "name": name, "input": input}))
                }
                Block::Other => None,
            })
            .collect()
    }
}

fn index_of(data: &Value) -> usize {
    data.get("index").and_then(Value::as_u64).unwrap_or(0) as usize
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> (StreamAccumulator, Vec<String>) {
        let mut parser = SseParser::new();
        let mut acc = StreamAccumulator::new();
        let mut texts = Vec::new();
        for chunk in chunks {
            for event in parser.feed(chunk) {
                if let Ok(Some(StreamUpdate::Text(t))) = acc.apply(&event) {
                    texts.push(t);
                }
            }
        }
        (acc, texts)
    }

    const STREAM: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Read\",\"input\":{}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\": \"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a.txt\\\"}\"}}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";

    #[test]
    fn assembles_text_and_tool_use_from_whole_stream() {
        let (acc, texts) = run(&[STREAM.as_bytes()]);
        assert_eq!(texts.concat(), "Hello world");
        assert_eq!(acc.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(acc.usage.input_tokens, 12);
        assert_eq!(acc.usage.output_tokens, 42);
        let content = acc.content();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["text"], "Hello world");
        assert_eq!(content[1]["name"], "Read");
        assert_eq!(content[1]["input"]["path"], "a.txt");
    }

    #[test]
    fn handles_chunks_split_at_every_byte_boundary() {
        let bytes = STREAM.as_bytes();
        let whole = run(&[bytes]).0.content();
        for split in 1..bytes.len() {
            let (left, right) = bytes.split_at(split);
            let (acc, texts) = run(&[left, right]);
            assert_eq!(acc.content(), whole, "split at {split}");
            assert_eq!(texts.concat(), "Hello world", "split at {split}");
        }
    }

    #[test]
    fn handles_crlf_line_endings_and_comments() {
        let text = STREAM.replace('\n', "\r\n");
        let (acc, texts) = run(&[format!(": keep-alive\r\n{text}").as_bytes()]);
        assert_eq!(texts.concat(), "Hello world");
        assert_eq!(acc.content().len(), 2);
    }

    #[test]
    fn splits_multibyte_characters_across_chunks() {
        let event = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"café ✓\"}}\n\n";
        let bytes = event.as_bytes();
        let split = bytes
            .iter()
            .position(|b| *b == 0xC3)
            .expect("accented char")
            + 1;
        let (_, texts) = run(&[&bytes[..split], &bytes[split..]]);
        assert_eq!(texts.concat(), "café ✓");
    }

    #[test]
    fn reports_error_events() {
        let mut parser = SseParser::new();
        let mut acc = StreamAccumulator::new();
        let events = parser.feed(
            b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        );
        let err = acc.apply(&events[0]).expect_err("error event");
        assert!(err.contains("busy"));
    }
}

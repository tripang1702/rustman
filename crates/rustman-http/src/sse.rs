//! Server-Sent Events: an incremental parser for the `text/event-stream`
//! format and a reader that forwards parsed events over an `mpsc` channel.

use std::fmt;

use futures_util::StreamExt;
use tokio::sync::mpsc;

use crate::error::describe;

/// Events buffered between the reader task and its subscriber.
const EVENT_BUFFER: usize = 256;

/// One complete SSE event: the fields present before its blank line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
}

impl fmt::Display for SseEvent {
    /// The event in wire form, including the blank line that separates it
    /// from the next event, so events can be appended to a body as they are.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(event) = &self.event {
            writeln!(f, "event: {event}")?;
        }
        if let Some(id) = &self.id {
            writeln!(f, "id: {id}")?;
        }
        for line in self.data.split('\n') {
            writeln!(f, "data: {line}")?;
        }
        writeln!(f)
    }
}

#[derive(Debug, Default)]
struct PendingEvent {
    event: Option<String>,
    id: Option<String>,
    data_lines: Vec<String>,
    saw_data: bool,
}

/// Incremental parser for an SSE byte stream. Arbitrary chunk splits,
/// UTF-8 sequences and all three line endings (CRLF, LF, CR) are handled;
/// incomplete events at EOF are discarded.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    pending: PendingEvent,
    at_start: bool,
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            at_start: true,
            ..Self::default()
        }
    }

    /// Feeds bytes from the stream and returns the events they completed.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return out;
        }
        self.buffer.extend_from_slice(chunk);
        self.drain_lines(false, &mut out);
        out
    }

    /// Handles the end of the stream: dispatches any line completed by a
    /// trailing line ending, then drops an event that never saw its blank
    /// line.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut out = Vec::new();
        self.drain_lines(true, &mut out);
        self.pending = PendingEvent::default();
        self.buffer.clear();
        out
    }

    fn drain_lines(&mut self, eof: bool, out: &mut Vec<SseEvent>) {
        while let Some(i) = self.buffer.iter().position(|&b| b == b'\r' || b == b'\n') {
            let consumed = if self.buffer[i] == b'\r' {
                // A trailing CR may be the first half of a CRLF split
                // across chunks; wait for the next chunk unless at EOF.
                if i + 1 == self.buffer.len() && !eof {
                    break;
                }
                if self.buffer.get(i + 1) == Some(&b'\n') {
                    i + 2
                } else {
                    i + 1
                }
            } else {
                i + 1
            };
            let line = self.buffer[..i].to_vec();
            self.buffer.drain(..consumed);
            self.process_line(&line, out);
        }
        if eof && !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            self.process_line(&line, out);
        }
    }

    fn process_line(&mut self, bytes: &[u8], out: &mut Vec<SseEvent>) {
        let decoded = String::from_utf8_lossy(bytes);
        let mut line: &str = &decoded;
        if self.at_start {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
            self.at_start = false;
        }
        if line.is_empty() {
            if self.pending.saw_data {
                out.push(SseEvent {
                    event: self.pending.event.take(),
                    data: self.pending.data_lines.join("\n"),
                    id: self.pending.id.take(),
                });
            }
            self.pending = PendingEvent::default();
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "data" => {
                self.pending.data_lines.push(value.to_owned());
                self.pending.saw_data = true;
            }
            "event" => self.pending.event = Some(value.to_owned()),
            "id" => self.pending.id = Some(value.to_owned()),
            _ => {}
        }
    }
}

/// Reads `response`'s body as SSE in the background, sending each event as
/// `Ok`, or the transport error as `Err` before the channel closes. Dropping
/// the receiver ends the task and the connection.
pub(crate) fn stream(response: reqwest::Response) -> mpsc::Receiver<Result<SseEvent, String>> {
    let (sender, receiver) = mpsc::channel(EVENT_BUFFER);
    tokio::spawn(async move {
        let mut body = response.bytes_stream();
        let mut parser = SseParser::new();
        loop {
            let chunk = tokio::select! {
                () = sender.closed() => return,
                chunk = body.next() => chunk,
            };
            let Some(chunk) = chunk else { break };
            match chunk {
                Ok(bytes) => {
                    for event in parser.push(&bytes) {
                        if sender.send(Ok(event)).await.is_err() {
                            return;
                        }
                    }
                }
                Err(error) => {
                    let _ = sender.send(Err(describe(&error))).await;
                    return;
                }
            }
        }
        for event in parser.finish() {
            if sender.send(Ok(event)).await.is_err() {
                return;
            }
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use std::io;

    use futures_util::stream;
    use reqwest::Body;

    use super::*;

    fn event(event: Option<&str>, id: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(str::to_owned),
            id: id.map(str::to_owned),
            data: data.to_owned(),
        }
    }

    #[test]
    fn parses_fields_and_multiline_data() {
        let mut parser = SseParser::new();
        let events = parser.push(
            b": comment\nevent: update\nid: 7\ndata: first\ndata: second\nunknown: ignored\n\n",
        );
        assert_eq!(events, [event(Some("update"), Some("7"), "first\nsecond")]);
    }

    #[test]
    fn only_events_with_data_are_dispatched_on_a_blank_line() {
        let mut parser = SseParser::new();
        assert!(
            parser
                .push(b": ping\n\nevent: lonely\nid: 1\n\n")
                .is_empty()
        );
        assert_eq!(
            parser.push(b"data\n\ndata: \n\n"),
            [event(None, None, ""), event(None, None, "")]
        );
    }

    #[test]
    fn strips_one_leading_space_and_handles_missing_colons() {
        let mut parser = SseParser::new();
        assert_eq!(
            parser.push(b"data:  two spaces\ndata:no space\ndata\nevent:  e\n\n"),
            [event(Some(" e"), None, " two spaces\nno space\n")]
        );
    }

    #[test]
    fn handles_every_split_and_line_ending() {
        let wire = "\u{feff}event: greet\r\nid: 1\r\ndata: h€llo\r\ndata: world\r\n\r\n".as_bytes();
        for chunk in [usize::MAX, 1, 2, 3] {
            let mut parser = SseParser::new();
            let mut events = Vec::new();
            let chunks: Vec<&[u8]> = if chunk == usize::MAX {
                vec![wire]
            } else {
                wire.chunks(chunk).collect()
            };
            for piece in chunks {
                events.extend(parser.push(piece));
            }
            events.extend(parser.finish());
            assert_eq!(
                events,
                [event(Some("greet"), Some("1"), "h€llo\nworld")],
                "chunk size {chunk}"
            );
        }
    }

    #[test]
    fn handles_cr_only_line_endings() {
        let mut parser = SseParser::new();
        assert!(
            parser
                .push(b"event: a\rdata: one\rdata: two\r\r")
                .is_empty()
        );
        assert_eq!(parser.finish(), [event(Some("a"), None, "one\ntwo")]);

        // A CR at the end of a chunk waits for a possible LF; once the next
        // chunk shows it wasn't CRLF, the blank line completes the event.
        let mut parser = SseParser::new();
        assert!(parser.push(b"data: x\r").is_empty());
        assert!(parser.push(b"\r").is_empty());
        assert_eq!(parser.finish(), [event(None, None, "x")]);
    }

    #[test]
    fn discards_an_incomplete_event_at_eof() {
        let mut parser = SseParser::new();
        assert!(parser.push(b"data: never finished\n").is_empty());
        assert!(parser.finish().is_empty());
        assert!(parser.push(b"\n\ndata: done\n\n").len() == 1);
    }

    #[test]
    fn multi_byte_characters_split_across_chunks_survive() {
        let wire = "data: €uro 日本\n\n".as_bytes();
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for byte in wire {
            events.extend(parser.push(&[*byte]));
        }
        assert_eq!(events, [event(None, None, "€uro 日本")]);
    }

    #[test]
    fn display_is_wire_like_with_a_blank_separator() {
        let full = event(Some("update"), Some("7"), "one\ntwo").to_string();
        assert_eq!(full, "event: update\nid: 7\ndata: one\ndata: two\n\n");
        assert_eq!(event(None, None, "hi").to_string(), "data: hi\n\n");
        assert_eq!(event(None, None, "").to_string(), "data: \n\n");
    }

    #[tokio::test]
    async fn stream_reports_body_errors_distinctly_from_eof() {
        let failing = stream::iter([Err::<Vec<u8>, _>(io::Error::other("connection reset"))]);
        let raw = http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::wrap_stream(failing))
            .unwrap();
        let mut events = stream(reqwest::Response::from(raw));
        let item = events.recv().await.expect("an error is forwarded");
        let error = item.expect_err("not an event");
        assert!(error.contains("connection reset"), "{error}");
        assert!(
            events.recv().await.is_none(),
            "the stream ends after the error"
        );
    }
}

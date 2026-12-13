//! SSH-exec host helper protocol. No PTY or network listener is involved.
use crate::{ExecControl, ExecReader, ExecWriter, SshConfig};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

pub const MAX_FRAME_SIZE: usize = 4 * 1024 * 1024;

/// A clean EOF is accepted only between frames; truncated headers/bodies fail.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<Value>> {
    let mut length = [0; 4];
    loop {
        match reader.read(&mut length[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    reader.read_exact(&mut length[1..])?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "helper frame length outside 1..=4 MiB",
        ));
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn write_frame(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.is_empty() || bytes.len() > MAX_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "helper frame exceeds 4 MiB",
        ));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Escape every shell metacharacter outside quotes. This works with POSIX and
/// fish login shells, including paths containing quotes, backslashes or spaces.
pub fn helper_command(path: &str) -> io::Result<String> {
    if !path.starts_with('/') || path.len() > 2048 || path.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "helper must be an absolute Unix path without control characters",
        ));
    }
    let mut command = String::with_capacity(path.len() + 16);
    command.push_str("exec ");
    for character in path.chars() {
        if !(character.is_ascii_alphanumeric() || "/._-".contains(character)) {
            command.push('\\');
        }
        command.push(character);
    }
    command.push_str(" serve");
    Ok(command)
}

#[derive(Debug)]
pub enum MobileError {
    Io(io::Error),
    Remote { code: String, message: String },
}
impl fmt::Display for MobileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Remote { code, message } => write!(formatter, "{code}: {message}"),
        }
    }
}
impl std::error::Error for MobileError {}
impl From<io::Error> for MobileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Invalidation events are coalesced per pane, never confused with RPC replies.
/// Oldest distinct panes are evicted when a consumer falls behind.
#[derive(Default)]
pub struct EventQueue {
    events: VecDeque<Value>,
}
impl EventQueue {
    pub const CAPACITY: usize = 128;

    pub fn push(&mut self, event: Value) {
        let Some(pane) = event_pane(&event) else {
            return;
        };
        if let Some(index) = self
            .events
            .iter()
            .position(|queued| event_pane(queued) == Some(pane))
        {
            self.events.remove(index);
        }
        if self.events.len() == Self::CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn remove_pane(&mut self, pane: &str) {
        self.events.retain(|event| event_pane(event) != Some(pane));
    }

    pub fn drain(&mut self) -> Vec<Value> {
        self.events.drain(..).collect()
    }
}

fn event_pane(event: &Value) -> Option<&str> {
    if event.get("event")?.as_str()? != "chat.changed" {
        return None;
    }
    event
        .get("params")?
        .get("pane_id")?
        .as_str()
        .filter(|pane| !pane.is_empty())
}

/// Keeps partially received headers/bodies across event polling timeouts.
#[derive(Default)]
struct FrameReader {
    header: [u8; 4],
    header_read: usize,
    body: Vec<u8>,
    body_read: usize,
}
impl FrameReader {
    fn receive(&mut self, reader: &mut impl Read) -> io::Result<Option<Value>> {
        while self.header_read < 4 {
            match reader.read(&mut self.header[self.header_read..]) {
                Ok(0) if self.header_read == 0 => return Ok(None),
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated helper header",
                    ))
                }
                Ok(count) => self.header_read += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        let length = u32::from_le_bytes(self.header) as usize;
        if length == 0 || length > MAX_FRAME_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "helper frame length outside 1..=4 MiB",
            ));
        }
        self.body.resize(length, 0);
        while self.body_read < length {
            match reader.read(&mut self.body[self.body_read..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated helper body",
                    ))
                }
                Ok(count) => self.body_read += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        let result = serde_json::from_slice(&self.body)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
        self.header_read = 0;
        self.body_read = 0;
        self.body.clear();
        result.map(Some)
    }
}

fn response_or_event(
    response: Value,
    id: u64,
    events: &mut EventQueue,
) -> Result<Option<Value>, MobileError> {
    if response.get("event").is_some() {
        if response.get("id").is_some() || event_pane(&response).is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid helper event").into());
        }
        events.push(response);
        Ok(None)
    } else {
        decode_response(response, id).map(Some)
    }
}

fn receive_response(
    mut receive: impl FnMut() -> io::Result<Option<Value>>,
    id: u64,
    events: &mut EventQueue,
) -> Result<Value, MobileError> {
    loop {
        let response = receive()?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "helper closed before reply")
        })?;
        if let Some(result) = response_or_event(response, id, events)? {
            return Ok(result);
        }
    }
}

/// Sequential request client. Opening on a bridge's control reuses its already
/// authenticated SSH connection; closing this client closes only its channel.
pub struct MobileClient {
    reader: ExecReader,
    writer: ExecWriter,
    control: ExecControl,
    next_id: u64,
    frames: FrameReader,
    events: EventQueue,
}
impl MobileClient {
    pub fn open(connection: &ExecControl, helper: &str) -> Result<Self, MobileError> {
        let channel = connection
            .exec(&helper_command(helper)?)
            .map_err(io::Error::other)?;
        Ok(Self::from_channel(channel))
    }

    /// Standalone helper connection, for hosts where no bridge is connected yet.
    pub fn connect(config: &SshConfig, helper: &str) -> Result<Self, MobileError> {
        let channel = crate::exec(config, &helper_command(helper)?).map_err(io::Error::other)?;
        Ok(Self::from_channel(channel))
    }

    fn from_channel(channel: crate::ExecChannel) -> Self {
        let (mut reader, writer, control) = channel.split();
        reader.set_read_timeout(Some(Duration::from_secs(20)));
        Self {
            reader,
            writer,
            control,
            next_id: 0,
            frames: FrameReader::default(),
            events: EventQueue::default(),
        }
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, MobileError> {
        if !params.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "helper params must be an object",
            )
            .into());
        }
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("helper request id exhausted"))?;
        let result = (|| {
            write_frame(
                &mut self.writer,
                &json!({"id": id, "method": method, "params": params}),
            )?;
            let deadline = Instant::now() + Duration::from_secs(20);
            receive_response(
                || {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "helper reply timed out",
                        ));
                    }
                    self.reader.set_read_timeout(Some(remaining));
                    self.frames.receive(&mut self.reader)
                },
                id,
                &mut self.events,
            )
        })();
        // A failed transport/framing exchange cannot safely be reused: a late
        // response could otherwise be mistaken for the next request's reply.
        if matches!(result, Err(MobileError::Io(_))) {
            let _ = self.control.close();
        }
        result
    }

    pub fn drain_events(&mut self) -> Vec<Value> {
        self.events.drain()
    }

    /// A timeout is idle, not channel failure. Partial frames remain buffered.
    /// Only this helper channel is closed on malformed data or transport failure.
    pub fn receive_event(&mut self, timeout: Duration) -> Result<Option<Value>, MobileError> {
        if let Some(event) = self.events.events.pop_front() {
            return Ok(Some(event));
        }
        self.reader.set_read_timeout(Some(timeout));
        let result = match self.frames.receive(&mut self.reader) {
            Ok(Some(event)) if event.get("id").is_none() && event_pane(&event).is_some() => {
                Ok(Some(event))
            }
            Ok(Some(_)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected helper response while awaiting event",
            )
            .into()),
            Ok(None) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "helper event channel closed",
            )
            .into()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        };
        if result.is_err() {
            let _ = self.control.close();
        }
        result
    }

    pub fn hello(&mut self) -> Result<Value, MobileError> {
        self.request("hello", json!({}))
    }
    pub fn ham_status(&mut self) -> Result<Value, MobileError> {
        self.request("ham.status", json!({}))
    }
    pub fn close(&self) -> io::Result<()> {
        self.control.close().map_err(io::Error::other)
    }
}
impl Drop for MobileClient {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn decode_response(mut response: Value, id: u64) -> Result<Value, MobileError> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid helper response or request id mismatch",
        )
    };
    if response.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(invalid().into());
    }
    match (response.get("result"), response.get("error")) {
        (Some(_), None) => Ok(response.as_object_mut().unwrap().remove("result").unwrap()),
        (None, Some(error)) => {
            let code = error
                .get("code")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            Err(MobileError::Remote {
                code: code.into(),
                message: message.into(),
            })
        }
        _ => Err(invalid().into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_preserve_boundaries_and_clean_eof() {
        let mut bytes = Vec::new();
        for id in [0, u64::MAX] {
            write_frame(&mut bytes, &json!({"id":id,"text":"한글"})).unwrap();
        }
        let mut input = bytes.as_slice();
        assert_eq!(read_frame(&mut input).unwrap().unwrap()["id"], 0);
        assert_eq!(read_frame(&mut input).unwrap().unwrap()["id"], u64::MAX);
        assert!(read_frame(&mut input).unwrap().is_none());
    }
    #[test]
    fn truncated_oversized_and_non_json_frames_fail() {
        for bytes in [
            vec![1],
            vec![2, 0, 0, 0, b'{'],
            vec![0, 0, 0, 0],
            ((MAX_FRAME_SIZE + 1) as u32).to_le_bytes().to_vec(),
            vec![1, 0, 0, 0, 0xff],
        ] {
            assert!(read_frame(&mut bytes.as_slice()).is_err());
        }
    }
    #[test]
    fn errors_and_request_ids_are_not_silently_accepted() {
        assert!(
            matches!(decode_response(json!({"id":7,"error":{"code":"timeout","message":"expired"}}),7), Err(MobileError::Remote {code, ..}) if code == "timeout")
        );
        for response in [
            json!({"id":8,"result":{}}),
            json!({"id":7,"result":{},"error":{}}),
            json!({"id":7,"error":{"code":2}}),
        ] {
            assert!(matches!(
                decode_response(response, 7),
                Err(MobileError::Io(_))
            ));
        }
    }
    #[test]
    fn helper_paths_are_literal_shell_arguments() {
        assert_eq!(
            helper_command("/a b/'$;\\mobile").unwrap(),
            "exec /a\\ b/\\'\\$\\;\\\\mobile serve"
        );
        assert!(helper_command("relative").is_err());
        assert!(helper_command("/x\nrun").is_err());
    }

    #[test]
    fn unsolicited_events_do_not_consume_a_reply() {
        let mut events = EventQueue::default();
        let event = json!({"event":"chat.changed","params":{"pane_id":"p1","signature":"a"}});
        assert!(response_or_event(event.clone(), 7, &mut events)
            .unwrap()
            .is_none());
        assert_eq!(
            response_or_event(json!({"id":7,"result":{"watching":true}}), 7, &mut events).unwrap(),
            Some(json!({"watching":true}))
        );
        assert_eq!(events.drain(), vec![event]);
        assert!(response_or_event(json!({"id":8,"result":{}}), 7, &mut events).is_err());
        assert!(response_or_event(
            json!({"id":7,"event":"chat.changed","params":{"pane_id":"p1"}}),
            7,
            &mut events
        )
        .is_err());
    }

    #[test]
    fn response_consumer_reads_event_before_reply_without_stealing_next_reply() {
        let mut request = Vec::new();
        write_frame(
            &mut request,
            &json!({"id":7,"method":"chat.watch","params":{"pane_id":"p1"}}),
        )
        .unwrap();
        assert_eq!(
            read_frame(&mut request.as_slice()).unwrap().unwrap()["id"],
            7
        );
        let event = json!({"event":"chat.changed","params":{"pane_id":"p1","history_id":"history","signature":"new"}});
        let mut wire = Vec::new();
        for frame in [
            event.clone(),
            json!({"id":7,"result":{"watching":true}}),
            json!({"id":8,"result":{"turns":[]}}),
        ] {
            write_frame(&mut wire, &frame).unwrap();
        }
        let mut input = wire.as_slice();
        let mut frames = FrameReader::default();
        let mut events = EventQueue::default();
        assert_eq!(
            receive_response(|| frames.receive(&mut input), 7, &mut events).unwrap(),
            json!({"watching":true})
        );
        assert_eq!(events.drain(), vec![event]);
        assert_eq!(
            receive_response(|| frames.receive(&mut input), 8, &mut events).unwrap(),
            json!({"turns":[]})
        );
        assert!(events.drain().is_empty());
        assert!(
            matches!(receive_response(|| frames.receive(&mut input), 9, &mut events),
            Err(MobileError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof)
        );
    }

    #[test]
    fn event_queue_coalesces_latest_pane_and_bounds_distinct_panes() {
        let mut events = EventQueue::default();
        for index in 0..EventQueue::CAPACITY + 10 {
            events.push(json!({"event":"chat.changed","params":{"pane_id":format!("p{index}"),"signature":"old"}}));
        }
        events
            .push(json!({"event":"chat.changed","params":{"pane_id":"p10","signature":"latest"}}));
        let drained = events.drain();
        assert_eq!(drained.len(), EventQueue::CAPACITY);
        assert_eq!(drained.last().unwrap()["params"]["signature"], "latest");
        assert!(!drained
            .iter()
            .any(|event| event["params"]["pane_id"] == "p0"));
        assert!(events.drain().is_empty());
    }

    #[test]
    fn polling_timeout_preserves_partial_header_and_body() {
        struct InterruptedReader {
            bytes: std::io::Cursor<Vec<u8>>,
            remaining: usize,
        }
        impl Read for InterruptedReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.remaining == 0 {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let count = buffer.len().min(self.remaining);
                let read = self.bytes.read(&mut buffer[..count])?;
                self.remaining -= read;
                Ok(read)
            }
        }
        let event = json!({"event":"chat.changed","params":{"pane_id":"p1","signature":"next"}});
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &event).unwrap();
        let mut input = InterruptedReader {
            bytes: std::io::Cursor::new(bytes),
            remaining: 2,
        };
        let mut frames = FrameReader::default();
        assert_eq!(
            frames.receive(&mut input).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        input.remaining = 8;
        assert_eq!(
            frames.receive(&mut input).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        input.remaining = usize::MAX;
        assert_eq!(frames.receive(&mut input).unwrap(), Some(event));
        assert!(frames.receive(&mut input).unwrap().is_none());
    }
}

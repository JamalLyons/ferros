//! DAP base-protocol framing: `Content-Length: <bytes>\r\n\r\n<UTF-8 JSON>`.
//!
//! [`read_frame`] reads one message's payload from a buffered byte stream, however the
//! bytes arrive (a frame split over many reads, or several frames in one read).
//! [`write_frame`] writes one. Header lines other than `Content-Length` are ignored, as
//! the specification allows; header names are case-insensitive.

use std::io::{self, BufRead, ErrorKind, Read, Write};

/// The largest payload accepted (64 MiB): a corrupt header must not allocate without
/// bound.
const MAX_PAYLOAD: usize = 64 << 20;

/// The longest header line accepted (8 KiB, line ending included): a stream without
/// newlines must not grow the line buffer without bound.
const MAX_HEADER_LINE: u64 = 8 << 10;

/// The most header lines accepted in one frame (64): a peer sending endless ignored
/// headers must not keep `read_frame` looping without bound.
const MAX_HEADER_LINES: usize = 64;

/// Read one frame's payload. `Ok(None)` when the stream ends cleanly between frames.
///
/// # Errors
///
/// The read error, or [`ErrorKind::InvalidData`] for a header without a valid
/// `Content-Length`, with a line longer than 8 KiB, or with more than 64 header lines,
/// or [`ErrorKind::UnexpectedEof`] when the stream ends inside a frame.
pub fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>>
{
    let mut length = None;
    let mut line = Vec::new();
    let mut started = false;
    let mut header_lines = 0usize;
    loop {
        line.clear();
        if reader.by_ref().take(MAX_HEADER_LINE).read_until(b'\n', &mut line)? == 0 {
            return if started {
                Err(io::Error::new(ErrorKind::UnexpectedEof, "stream ended inside a DAP header"))
            } else {
                Ok(None)
            };
        }
        started = true;
        if !line.ends_with(b"\n") && line.len() as u64 >= MAX_HEADER_LINE {
            return Err(invalid(format!("a DAP header line exceeds {MAX_HEADER_LINE} bytes")));
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| invalid("a DAP header line is not UTF-8"))?
            .trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        header_lines += 1;
        if header_lines > MAX_HEADER_LINES {
            return Err(invalid(format!("DAP frame has more than {MAX_HEADER_LINES} header lines")));
        }
        let Some((name, value)) = text.split_once(':') else {
            return Err(invalid(format!("malformed DAP header line {text:?}")));
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let value: usize = value
                .trim()
                .parse()
                .map_err(|_| invalid(format!("invalid Content-Length {:?}", value.trim())))?;
            if value > MAX_PAYLOAD {
                return Err(invalid(format!("Content-Length {value} exceeds {MAX_PAYLOAD}")));
            }
            length = Some(value);
        }
    }
    let length = length.ok_or_else(|| invalid("DAP header without Content-Length"))?;
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).map_err(|error| {
        if error.kind() == ErrorKind::UnexpectedEof {
            io::Error::new(ErrorKind::UnexpectedEof, "stream ended inside a DAP message")
        } else {
            error
        }
    })?;
    Ok(Some(payload))
}

/// Write `payload` as one frame and flush it.
///
/// # Errors
///
/// The write error.
pub fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()>
{
    write!(writer, "Content-Length: {}\r\n\r\n", payload.len())?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Fuzz check (`just fuzz dap_frame`, and the corpus replay test): read `data` as a
/// stream of frames, whole and one byte per read, and panic if the two disagree or a
/// payload does not survive a write and read back.
#[cfg(any(test, fuzzing))]
pub fn check_frames(data: &[u8])
{
    use std::io::{BufReader, Cursor};

    /// Each frame's payload, or the error kind that ended the stream.
    fn frames(reader: &mut impl BufRead) -> Vec<Result<Vec<u8>, ErrorKind>>
    {
        let mut frames = Vec::new();
        loop {
            match read_frame(reader) {
                Ok(Some(payload)) => frames.push(Ok(payload)),
                Ok(None) => return frames,
                Err(error) => {
                    frames.push(Err(error.kind()));
                    return frames;
                }
            }
        }
    }

    let whole = frames(&mut Cursor::new(data));
    let split = frames(&mut BufReader::with_capacity(1, Cursor::new(data)));
    assert_eq!(whole, split, "framing depends on how the bytes arrive");
    for payload in whole.iter().filter_map(|frame| frame.as_ref().ok()) {
        assert!(payload.len() <= MAX_PAYLOAD);
        let mut bytes = Vec::new();
        write_frame(&mut bytes, payload).expect("writing to a Vec");
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader).ok().flatten().as_ref(), Some(payload));
        assert!(matches!(read_frame(&mut reader), Ok(None)));
    }
}

fn invalid(message: impl Into<String>) -> io::Error
{
    io::Error::new(ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests
{
    use std::io::{BufReader, Cursor, Read};

    use super::*;

    fn framed(payload: &str) -> Vec<u8>
    {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, payload.as_bytes()).unwrap();
        bytes
    }

    /// A reader that hands out at most `step` bytes per read, so a frame arrives split.
    struct Trickle
    {
        bytes: Cursor<Vec<u8>>,
        step: usize,
    }

    impl Read for Trickle
    {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>
        {
            let len = buf.len().min(self.step);
            self.bytes.read(&mut buf[..len])
        }
    }

    #[test]
    fn writes_the_content_length_of_the_utf8_bytes()
    {
        assert_eq!(framed("{\"a\":\"é\"}"), b"Content-Length: 10\r\n\r\n{\"a\":\"\xc3\xa9\"}");
    }

    #[test]
    fn reads_concatenated_frames_one_at_a_time()
    {
        let mut bytes = framed(r#"{"seq":1}"#);
        bytes.extend(framed(r#"{"seq":2}"#));
        bytes.extend(framed("{}"));
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), br#"{"seq":1}"#);
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), br#"{"seq":2}"#);
        assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"{}");
        assert_eq!(read_frame(&mut reader).unwrap(), None);
    }

    #[test]
    fn reads_frames_split_across_reads()
    {
        let mut bytes = framed(r#"{"seq":1,"command":"initialize"}"#);
        bytes.extend(framed(r#"{"seq":2}"#));
        for step in [1, 2, 7, 23] {
            let mut reader = BufReader::with_capacity(
                4,
                Trickle {
                    bytes: Cursor::new(bytes.clone()),
                    step,
                },
            );
            assert_eq!(
                read_frame(&mut reader).unwrap().unwrap(),
                br#"{"seq":1,"command":"initialize"}"#,
                "step {step}"
            );
            assert_eq!(read_frame(&mut reader).unwrap().unwrap(), br#"{"seq":2}"#, "step {step}");
            assert_eq!(read_frame(&mut reader).unwrap(), None, "step {step}");
        }
    }

    #[test]
    fn ignores_other_headers_and_header_case()
    {
        let bytes = b"content-type: application/json\r\nCONTENT-LENGTH:  2\r\n\r\n{}".to_vec();
        assert_eq!(read_frame(&mut Cursor::new(bytes)).unwrap().unwrap(), b"{}");
        let bare_newlines = b"Content-Length: 2\n\n{}".to_vec();
        assert_eq!(read_frame(&mut Cursor::new(bare_newlines)).unwrap().unwrap(), b"{}");
    }

    #[test]
    fn rejects_bad_headers_and_truncated_frames()
    {
        let kind = |bytes: &[u8]| read_frame(&mut Cursor::new(bytes.to_vec())).unwrap_err().kind();
        assert_eq!(kind(b"\r\n{}"), ErrorKind::InvalidData);
        assert_eq!(kind(b"Content-Length: two\r\n\r\n{}"), ErrorKind::InvalidData);
        assert_eq!(kind(b"no colon\r\n\r\n"), ErrorKind::InvalidData);
        assert_eq!(kind(b"Content-Length: 99999999999\r\n\r\n"), ErrorKind::InvalidData);
        assert_eq!(kind(b"Content-Length: 5\r\n\r\n{}"), ErrorKind::UnexpectedEof);
        assert_eq!(kind(b"Content-Length: 5\r\n"), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn rejects_an_overlong_header_line()
    {
        let long = vec![b'x'; 9 << 10];
        let error = read_frame(&mut Cursor::new(long)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
        let mut padded = format!("X-Pad: {}\r\n", "y".repeat(8000)).into_bytes();
        padded.extend(framed("{}"));
        assert_eq!(read_frame(&mut Cursor::new(padded)).unwrap().unwrap(), b"{}");
    }

    #[test]
    fn rejects_too_many_header_lines()
    {
        let mut at_cap = Vec::new();
        for i in 1..MAX_HEADER_LINES {
            at_cap.extend_from_slice(format!("X-Header-{i}: ok\r\n").as_bytes());
        }
        at_cap.extend(framed("{}"));
        assert_eq!(read_frame(&mut Cursor::new(at_cap)).unwrap().unwrap(), b"{}");

        let mut over_cap = Vec::new();
        for i in 0..MAX_HEADER_LINES {
            over_cap.extend_from_slice(format!("X-Header-{i}: ok\r\n").as_bytes());
        }
        over_cap.extend(framed("{}"));
        let error = read_frame(&mut Cursor::new(over_cap)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
    }

    /// Every input in `fuzz/corpus/dap_frame` (checked in; `just fuzz dap_frame` adds to it)
    /// passes the fuzz check on stable.
    #[test]
    fn replays_the_fuzz_corpus()
    {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/dap_frame");
        let mut inputs = 0;
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
            let path = entry.unwrap().path();
            check_frames(&std::fs::read(&path).unwrap());
            inputs += 1;
        }
        assert!(inputs > 0, "{} is empty", dir.display());
    }
}

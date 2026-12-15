//! The driver's half of the Memory pane: reading the rows on screen ([`Cmd::ReadMemory`]) and
//! finding the address a value points at ([`Cmd::MemoryOf`]).
//!
//! A read that fails as a whole is read again row by row, so one unmapped page marks only its
//! own rows unreadable. An unreadable row is data for the pane (`??`), never a message.
//!
//! [`Cmd::ReadMemory`]: crate::tui::msg::Cmd::ReadMemory
//! [`Cmd::MemoryOf`]: crate::tui::msg::Cmd::MemoryOf

use ferros_controller::{Address, Controller, DebuggerError, NodeEvaluation, Path, ThreadId};

use super::super::msg::Update;
use super::super::panes::memory::{ROW, ROW_LEN};

/// The most bytes one read takes: far more than a screen of rows.
const MAX_READ: usize = 64 * 1024;

/// Read `len` bytes at `address` by [`ROW`]s. `None` when the program is not stopped: the
/// pane asks again at the next stop.
pub fn read(controller: &Controller, address: u64, len: usize) -> Option<Update>
{
    let len = len.min(MAX_READ);
    let stop_generation = controller.status().ok()?.stop_generation;
    let row = ROW_LEN;
    let count = len.div_ceil(row);
    let rows = match controller.read_memory(Address::new(address), count * row) {
        Ok(bytes) => {
            let mut rows: Vec<Option<Vec<u8>>> = bytes.chunks(row).map(|chunk| Some(chunk.to_vec())).collect();
            rows.resize(count, None);
            rows
        }
        Err(DebuggerError::NotStopped) => return None,
        Err(_) => (0..count as u64)
            .map(|i| {
                let at = address.checked_add(i * ROW)?;
                controller.read_memory(Address::new(at), row).ok()
            })
            .collect(),
    };
    Some(Update::Memory {
        stop_generation,
        address,
        rows,
    })
}

/// The address the value at `path` in frame `frame` of `thread` points at: the node's
/// [`data_address`](ferros_controller::ValueNode::data_address) (a reference's or `Box`'s
/// target, a slice's, `Vec`'s or `String`'s data), or else the leading address of a
/// pointer's text (`0x0`, a null pointer), or else the `data_ptr` of a slice or `&str`.
pub fn address_of(controller: &Controller, thread: Option<ThreadId>, frame: usize, path: &str) -> Update
{
    let fail = |error: &dyn std::fmt::Display| Update::Message(format!("cannot show memory of {path}: {error}"));
    let Some(thread) = thread else {
        return fail(&"no thread is selected");
    };
    let summary = |text: &str| -> Result<Option<u64>, String> {
        let parsed = Path::parse(text).map_err(|error| error.to_string())?;
        match controller.evaluate_node(thread, frame, parsed) {
            Ok(NodeEvaluation::Value(node)) => match node.unavailable {
                Some(reason) => Err(reason),
                None => Ok(node
                    .data_address
                    .map(Address::value)
                    .or_else(|| leading_address(&node.summary))),
            },
            Ok(NodeEvaluation::NotFound) => Err("no such variable".to_owned()),
            Ok(NodeEvaluation::Invalid(error)) => Err(error.to_string()),
            Err(error) => Err(error.to_string()),
        }
    };
    let address = match summary(path) {
        Ok(Some(address)) => Some(address),
        Ok(None) => summary(&format!("({path}).data_ptr")).ok().flatten(),
        Err(error) => return fail(&error),
    };
    match address {
        Some(address) => Update::MemoryAddress {
            path: Some(path.to_owned()),
            address,
        },
        None => fail(&"it is not a pointer, a reference, a slice, a Box, a Vec or a string, or it is empty"),
    }
}

/// The `0x` hex number a value's text starts with, ended by a space or the text's end.
fn leading_address(text: &str) -> Option<u64>
{
    let hex = text.strip_prefix("0x")?;
    let end = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
    // `end` follows ASCII hex digits, so it is a char boundary.
    let (digits, rest) = hex.split_at_checked(end)?;
    if digits.is_empty() || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

#[cfg(test)]
mod tests
{
    use super::leading_address;

    #[test]
    fn a_pointer_or_reference_text_gives_its_leading_address_and_other_text_none()
    {
        assert_eq!(leading_address("0x16fdff0a0 -> 5"), Some(0x0001_6fdf_f0a0));
        assert_eq!(leading_address("0x0 (len: 0)"), Some(0));
        assert_eq!(leading_address("0x1000"), Some(0x1000));
        assert_eq!(leading_address("0x1000 <main>"), Some(0x1000));
        assert_eq!(leading_address("\"hi there\""), None);
        assert_eq!(leading_address("0x"), None);
        assert_eq!(leading_address("0x12g"), None);
        assert_eq!(leading_address("42"), None);
        assert_eq!(leading_address("0x1f é"), Some(0x1f));
        assert_eq!(leading_address("0x1fé"), None);
        assert_eq!(leading_address("0xé"), None);
        assert_eq!(leading_address("é0x1f"), None);
    }
}

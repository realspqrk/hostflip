use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The transport failed (device gone, I/O error).
    Transport(String),
    /// No matching reply within the timeout.
    Timeout,
    /// HID++ 2.0 error reply (`sub == 0xFF`).
    Hidpp20(u8),
    /// HID++ 1.0 error reply (`sub == 0x8F`), typically from the receiver for an
    /// empty or unreachable slot.
    Hidpp10(u8),
    /// Reply too short or otherwise not what the call expects.
    Malformed(&'static str),
}

impl std::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Transport(e) => write!(f, "transport: {e}"),
            Error::Timeout => write!(f, "timeout"),
            Error::Hidpp20(c) => write!(f, "HID++2.0 error 0x{c:02X} ({})", hidpp20_error_name(*c)),
            Error::Hidpp10(c) => write!(f, "HID++1.0 error 0x{c:02X} ({})", hidpp10_error_name(*c)),
            Error::Malformed(what) => write!(f, "malformed reply: {what}"),
        }
    }
}

pub fn hidpp20_error_name(code: u8) -> &'static str {
    match code {
        0x00 => "no error",
        0x01 => "unknown",
        0x02 => "invalid argument",
        0x03 => "out of range",
        0x04 => "hardware error",
        0x05 => "logitech internal",
        0x06 => "invalid feature index",
        0x07 => "invalid function",
        0x08 => "busy",
        0x09 => "unsupported",
        _ => "?",
    }
}

pub fn hidpp10_error_name(code: u8) -> &'static str {
    match code {
        0x01 => "invalid sub id",
        0x02 => "invalid address",
        0x03 => "invalid value",
        0x04 => "connect fail",
        0x05 => "too many devices",
        0x06 => "already exists",
        0x07 => "busy",
        0x08 => "unknown device",
        0x09 => "resource error",
        0x0A => "request unavailable",
        0x0B => "invalid param value",
        0x0C => "wrong pin code",
        _ => "?",
    }
}

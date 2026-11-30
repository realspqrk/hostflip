//! HID++ 1.0 receiver registers (Bolt, Unifying). Pairing queries answer even when the
//! paired device is connected to another host.

use crate::error::Error;
use crate::report::DEVNUM_RECEIVER;
use crate::session::{DEFAULT_TIMEOUT, Session, Transport};

/// Write short register.
pub const SET_REGISTER: u8 = 0x80;
/// Read short register.
pub const GET_REGISTER: u8 = 0x81;
/// Read long register.
pub const READ_LONG_REGISTER: u8 = 0x83;
/// Short register 0x00: HID++ notification flags, 3 bytes big-endian.
pub const REG_NOTIFICATIONS: u8 = 0x00;
/// Short register 0x02: connection state; writing `0x02` makes the receiver announce
/// every paired device with a `0x41` notification ("fake arrivals").
pub const REG_CONNECTION: u8 = 0x02;
/// Notification flag: device link up/down (`0x41`).
pub const NOTIFY_WIRELESS: u32 = 0x00_0100;
/// Notification flag: HID++ software present.
pub const NOTIFY_SOFTWARE_PRESENT: u32 = 0x00_0800;
/// Long register 0x2B5 (RECEIVER_INFO) is addressed as 0xB5 with sub 0x83.
pub const RECEIVER_INFO: u8 = 0xB5;
const BOLT_PAIRING_INFO: u8 = 0x50;
const BOLT_DEVICE_NAME: u8 = 0x60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    /// HID++ 1.0 device kind (1 keyboard, 2 mouse, ...).
    pub kind: u8,
    pub wpid: u16,
    pub serial: u32,
}

pub fn kind10_name(kind: u8) -> &'static str {
    match kind {
        1 => "keyboard",
        2 => "mouse",
        3 => "numpad",
        4 => "presenter",
        8 => "trackball",
        9 => "touchpad",
        _ => "?",
    }
}

impl<T: Transport> Session<T> {
    /// Read the receiver's notification flags (register 0x00).
    pub fn notification_flags(&mut self) -> Result<u32, Error> {
        let p = self.register_request(
            DEVNUM_RECEIVER,
            GET_REGISTER,
            REG_NOTIFICATIONS,
            &[],
            DEFAULT_TIMEOUT,
            |_| true,
        )?;
        Ok(u32::from_be_bytes([0, p[0], p[1], p[2]]))
    }

    /// Write the receiver's notification flags (register 0x00, low 24 bits).
    pub fn set_notification_flags(&mut self, flags: u32) -> Result<(), Error> {
        let [_, a, b, c] = flags.to_be_bytes();
        self.register_request(
            DEVNUM_RECEIVER,
            SET_REGISTER,
            REG_NOTIFICATIONS,
            &[a, b, c],
            DEFAULT_TIMEOUT,
            |_| true,
        )
        .map(|_| ())
    }

    /// Ask the receiver to send a `0x41` notification for every paired device
    /// (register 0x02 := 0x02). Devices that are already online produce no event of
    /// their own; this is how a fresh client learns about them.
    pub fn request_arrivals(&mut self) -> Result<(), Error> {
        self.register_request(
            DEVNUM_RECEIVER,
            SET_REGISTER,
            REG_CONNECTION,
            &[0x02],
            DEFAULT_TIMEOUT,
            |_| true,
        )
        .map(|_| ())
    }

    /// Bolt pairing info for `devnum` (1..6). Error if the slot is empty.
    pub fn bolt_pairing(&mut self, devnum: u8) -> Result<Pairing, Error> {
        let sel = BOLT_PAIRING_INFO + devnum;
        let p = self.register_request(
            DEVNUM_RECEIVER,
            READ_LONG_REGISTER,
            RECEIVER_INFO,
            &[sel],
            DEFAULT_TIMEOUT,
            |p| p[0] == sel,
        )?;
        if p.len() < 8 {
            return Err(Error::Malformed("short pairing info"));
        }
        Ok(Pairing {
            kind: p[1] & 0x0F,
            wpid: u16::from_be_bytes([p[3], p[2]]),
            serial: u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
        })
    }

    /// Bolt device codename as stored in the receiver (first 14 bytes).
    pub fn bolt_codename(&mut self, devnum: u8) -> Result<String, Error> {
        let sel = BOLT_DEVICE_NAME + devnum;
        let p = self.register_request(
            DEVNUM_RECEIVER,
            READ_LONG_REGISTER,
            RECEIVER_INFO,
            &[sel, 0x01],
            DEFAULT_TIMEOUT,
            |p| p[0] == sel,
        )?;
        let len = (p[2] as usize).min(14).min(p.len().saturating_sub(3));
        Ok(String::from_utf8_lossy(&p[3..3 + len]).to_string())
    }
}

#[cfg(test)]
mod tests {
    use crate::session::fake::*;
    use crate::{Error, Session};

    #[test]
    fn bolt_pairing_register() {
        let t = FakeTransport::new(|req| {
            assert_eq!(&req[..4], &[0x10, 0xFF, 0x83, 0xB5]);
            match req[4] {
                // Long reply to a short request; bytes from the Linux host (slot 1).
                0x51 => vec![long(&[
                    0x11, 0xFF, 0x83, 0xB5, 0x51, 0x02, 0x34, 0xB0, 0xCF, 0x92, 0x19, 0x1C,
                ])],
                _ => vec![vec![0x10, 0xFF, 0x8F, 0x83, 0xB5, 0x08, 0x00]],
            }
        });
        let mut s = Session::new(t, 0x0C);
        let p = s.bolt_pairing(1).unwrap();
        assert_eq!((p.kind, p.wpid, p.serial), (2, 0xB034, 0xCF92191C));
        assert_eq!(s.bolt_pairing(3), Err(Error::Hidpp10(0x08)));
    }

    #[test]
    fn notification_setup_registers() {
        // Receiver echoes register writes; register 0x00 read returns 3 flag bytes.
        let t = FakeTransport::new(|req| match (req[2], req[3]) {
            (0x81, 0x00) => vec![vec![0x10, 0xFF, 0x81, 0x00, 0x10, 0x01, 0x00]],
            (0x80, r) => vec![vec![0x10, 0xFF, 0x80, r, 0, 0, 0]],
            _ => vec![],
        });
        let mut s = Session::new(t, 0x0C);
        assert_eq!(s.notification_flags().unwrap(), 0x10_0100);
        s.set_notification_flags(0x10_0900).unwrap();
        s.request_arrivals().unwrap();
        let w = &s.transport().written;
        assert_eq!(&w[1][..7], &[0x10, 0xFF, 0x80, 0x00, 0x10, 0x09, 0x00]);
        assert_eq!(&w[2][..7], &[0x10, 0xFF, 0x80, 0x02, 0x02, 0x00, 0x00]);
    }
}

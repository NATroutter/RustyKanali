//! Sends overlay layouts and label updates to the display.

use std::time::Duration;

use crate::device::Session;
use crate::error::Result;
pub use crate::playback::protocol::MISSING_FONT;
use crate::playback::protocol::{command, fields, headerless, request};

/// Time for the display to confirm a layout.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// Sends an overlay layout (201) and waits for the display to confirm it.
/// A missing confirmation is logged, not an error: the display draws the
/// layout either way.
pub fn send_layout(session: &mut Session, body: &[u8]) -> Result<()> {
    let track = session.next_track();
    let frame = request(1, track, command::OVERLAY_LAYOUT, body);
    let confirmed = session.exchange_optional(frame, REPLY_TIMEOUT, |payload| {
        overlay_reply(payload, track)
    })?;
    if confirmed.is_none() {
        log::warn!("The display did not confirm the overlay layout.");
    }
    Ok(())
}

/// Sends new label texts (300). The display does not reply.
pub fn send_batch(session: &Session, body: &[u8]) -> Result<()> {
    session.write(headerless(command::METRIC_BATCH, body))
}

/// Removes the overlay.
pub fn clear(session: &mut Session) -> Result<()> {
    send_layout(session, &[])
}

/// Reads the reply to the layout with `track`. `Ok(None)` means the frame
/// belongs to another transaction.
fn overlay_reply(payload: &[u8], track: u64) -> std::result::Result<Option<()>, String> {
    let ack = command::reply(command::WRITE_CONFIG);
    let mut header = None;
    let mut error = None;
    let mut acknowledged = false;
    fields(payload, |number, value| {
        match number {
            1 => header = Some(value.bytes()?),
            2 => error = Some(value.bytes()?),
            n if n == ack => acknowledged = true,
            _ => {}
        }
        Ok(())
    })?;
    let Some(header) = header else {
        return Ok(None);
    };
    let mut reply_track = None;
    fields(header, |number, value| {
        if number == 2 {
            reply_track = Some(value.integer()?);
        }
        Ok(())
    })?;
    if reply_track != Some(track) {
        return Ok(None);
    }
    let mut code = 0;
    let mut reason = "";
    if let Some(error) = error {
        fields(error, |number, value| {
            match number {
                1 => code = value.integer()?,
                2 => reason = value.string()?,
                _ => {}
            }
            Ok(())
        })?;
    }
    match code {
        0 if acknowledged => Ok(Some(())),
        0 => Ok(None),
        MISSING_FONT => {
            log::warn!(
                "The display lacks a font of the overlay and skipped those labels ({reason})."
            );
            Ok(Some(()))
        }
        _ => Err(format!(
            "The display rejected the overlay (code {code}, {reason:?})."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::protocol::{command, put_integer, put_message};

    fn reply(track: u64, code: Option<u64>) -> Vec<u8> {
        let mut header = Vec::new();
        put_integer(&mut header, 1, 1);
        put_integer(&mut header, 2, track);
        let mut payload = Vec::new();
        put_message(&mut payload, 1, &header);
        if let Some(code) = code {
            let mut error = Vec::new();
            put_integer(&mut error, 1, code);
            put_message(&mut error, 2, b"missing font label skipped");
            put_message(&mut payload, 2, &error);
        }
        put_message(&mut payload, command::reply(command::WRITE_CONFIG), &[]);
        payload
    }

    #[test]
    fn reply_with_code_zero_is_accepted() {
        assert_eq!(overlay_reply(&reply(9, Some(0)), 9), Ok(Some(())));
        assert_eq!(overlay_reply(&reply(9, None), 9), Ok(Some(())));
    }

    #[test]
    fn reply_with_missing_font_is_accepted() {
        assert_eq!(
            overlay_reply(&reply(9, Some(MISSING_FONT)), 9),
            Ok(Some(()))
        );
    }

    #[test]
    fn reply_with_code_two_is_error() {
        let error = overlay_reply(&reply(9, Some(2)), 9).unwrap_err();
        assert!(error.contains("code 2"), "{error}");
    }

    #[test]
    fn reply_with_other_track_is_skipped() {
        assert_eq!(overlay_reply(&reply(8, Some(2)), 9), Ok(None));
    }
}

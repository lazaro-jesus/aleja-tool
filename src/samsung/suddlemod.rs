//! Experimental AT command: reboot a Samsung phone from normal/MTP
//! mode into Download mode with `AT+SUDDLMOD=0,0` over the modem
//! serial port.
//!
//! Source of the command: the Samsung/Android AT command notebook
//! fsinnes/Mobile-Diagnostics-Research. UNVERIFIED on real hardware:
//! nothing in this module claims the reboot works until a lab test
//! sees the phone re-enumerate in Download mode (Odin PIT read).
//!
//! Deliberately NOT part of the device-info reader nor of any FRP
//! flow: the command is only sent by the dedicated experimental
//! action (console menu / GUI button). It sends exactly one AT
//! command and shows the modem reply verbatim; it never interprets
//! an OK reply as proof that the phone rebooted.

use crate::core::bulk_channel::ChannelError;
use crate::samsung::frp::{AtResult, FrpAtSession};

/// The raw command, exactly as listed in the notebook.
pub const AT_SUDDLMOD_DOWNLOAD: &str = "AT+SUDDLMOD=0,0";

/// Sends the command on the modem port and returns the opened port
/// name plus the raw modem reply. `port`: `Some(name)` opens that
/// port by name, `None` auto-picks the single Samsung modem port
/// (same rule as the FRP AT flow: several candidates is an error,
/// never a blind first pick). The reply status only classifies the
/// reply text (OK / ERROR / no terminal): it does NOT prove the
/// phone rebooted into Download mode.
pub fn reboot_to_download_via_at(
    port: Option<&str>,
) -> Result<(String, AtResult), ChannelError> {
    let mut session = match port {
        Some(name) => FrpAtSession::open_named(name),
        None => FrpAtSession::open(),
    }?;
    let port_name = session.port_name().to_string();
    let result = session.send(AT_SUDDLMOD_DOWNLOAD)?;
    Ok((port_name, result))
}

/// Renders the outcome for the console/GUI log: the classified
/// one-liner plus the raw reply verbatim, plus an explicit warning
/// that a reboot into Download mode is NOT confirmed until the
/// phone is seen re-enumerating in Download mode.
pub fn format_suddlemod_outcome(result: &AtResult) -> String {
    let raw = if result.reply.trim().is_empty() {
        "(no reply bytes)".to_string()
    } else {
        result.reply.trim_end().to_string()
    };
    format!(
        "{}\nraw reply:\n{}\nEXPERIMENTAL, UNVERIFIED: the reply above is shown as received. \
         It does NOT confirm a reboot into Download mode: only seeing the phone \
         re-enumerate in Download mode (Odin PIT read) confirms it.",
        result.display(),
        raw
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samsung::frp::AtStatus;

    fn result(reply: &str, status: AtStatus) -> AtResult {
        AtResult {
            command: AT_SUDDLMOD_DOWNLOAD.to_string(),
            reply: reply.to_string(),
            status,
        }
    }

    #[test]
    fn command_constant_is_exact() {
        assert_eq!(AT_SUDDLMOD_DOWNLOAD, "AT+SUDDLMOD=0,0");
    }

    #[test]
    fn format_ok_reply_shows_raw_reply_and_warning() {
        let text = format_suddlemod_outcome(&result(
            "AT+SUDDLMOD=0,0\r\nOK\r\n",
            AtStatus::Success,
        ));
        assert!(text.contains("OK"));
        assert!(text.contains("AT+SUDDLMOD=0,0"));
        assert!(text.contains("NOT confirm a reboot into Download mode"));
    }

    #[test]
    fn format_error_reply_shows_raw_reply_and_warning() {
        let text = format_suddlemod_outcome(&result(
            "AT+SUDDLMOD=0,0\r\nERROR\r\n",
            AtStatus::Failure,
        ));
        assert!(text.contains("ERROR"));
        assert!(text.contains("NOT confirm a reboot into Download mode"));
    }

    #[test]
    fn format_empty_reply_shows_no_bytes_and_warning() {
        let text = format_suddlemod_outcome(&result("", AtStatus::Indeterminate));
        assert!(text.contains("(no reply bytes)"));
        assert!(text.contains("NOT confirm a reboot into Download mode"));
    }
}

//! Change the CSC (sales code) of a Samsung phone with AT commands.
//!
//! Source: Alephgsm/Change-CSC-AT-Command (README only, read in full
//! 2026-12-06). The repo documents one procedure, in order:
//!   1. boot the device to normal mode;
//!   2. dial `*#0*#` on the dialer (test mode — this opens the modem AT port);
//!   3. on the serial port, 1000 ms delay after every command;
//!   4. `AT+SWATD=0`, `AT+ACTIVATE=0,0,0`, `AT+SWATD=1`;
//!   5. `AT+PRECONFG=2,<CSC>` (repo example: `AT+PRECONFG=2,THL`);
//!   6. `AT+CFUN=1,1` to reboot.
//! Stated compatibility: Android 9-10, and some Android 11 devices. Nothing
//! newer is claimed — on Android 12+ this sequence is UNVERIFIED and
//! `*#0*#` / PRECONFG may be blocked or removed.
//!
//! What ALEJA already had: CSC is only READ today
//! (`adb::device_info::fill_adb_info` reads `ro.csc.sales_code` into
//! `extra["sales code"]`, and `csc_carrier()` maps just four verified US
//! codes for display). The AT transport already exists (`FrpAtSession`,
//! used by `samsung::suddlemod` and `samsung::at_manual`). This module is
//! the guided, validated version of sending those five commands by hand in
//! the manual AT form: same session, same reply handling, plus CSC
//! validation, the 1 s pacing, and abort-on-first-failure.
//!
//! Deliberately NOT part of the device-info reader nor of any FRP flow:
//! like `suddlemod`, this is a dedicated action (console menu / GUI button)
//! only. It never runs automatically, and it never sends `AT+CFUN=1,1`
//! after a failed PRECONFG. The caller shows the current CSC
//! (from `read_adb_info`) before asking for the new one, and re-reads it
//! after the reboot to confirm.

use std::thread;
use std::time::Duration;

use crate::core::bulk_channel::ChannelError;
use crate::samsung::frp::{AtResult, AtStatus, FrpAtSession};

/// Delay after every command, from the repo README (1000 ms).
pub const CSC_COMMAND_DELAY: Duration = Duration::from_millis(1000);

/// The three setup commands, in order, exactly as documented.
pub const AT_SWATD_OFF: &str = "AT+SWATD=0";
/// Second setup command: three zero arguments, exactly as documented.
pub const AT_ACTIVATE: &str = "AT+ACTIVATE=0,0,0";
pub const AT_SWATD_ON: &str = "AT+SWATD=1";

/// Reboot command (last step). Only sent after PRECONFG answers OK.
pub const AT_CFUN_REBOOT: &str = "AT+CFUN=1,1";

/// Validates a CSC code the way the tool needs it: exactly 3 characters,
/// ASCII uppercase letters or digits (`THL`, `XAU`, ...). The repo accepts
/// anything; ALEJA does not send an unvalidated code to the modem.
/// Lowercase is rejected (not silently uppercased): the technician should
/// see what will be sent.
pub fn validate_csc_code(code: &str) -> Result<String, String> {
    let code = code.trim();
    if code.len() != 3 {
        return Err(format!(
            "CSC code must be exactly 3 characters, got {code:?} ({} characters)",
            code.chars().count()
        ));
    }
    if !code
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "CSC code must be uppercase letters/digits only, got {code:?}"
        ));
    }
    Ok(code.to_string())
}

/// The PRECONFG command for a validated CSC code.
pub fn preconfg_command(csc: &str) -> String {
    format!("AT+PRECONFG=2,{csc}")
}

/// Builds the full 5-command sequence for a CSC code, in send order.
/// Pure (no port): the GUI/console can preview it before confirming.
pub fn build_csc_sequence(csc: &str) -> Result<Vec<String>, String> {
    let csc = validate_csc_code(csc)?;
    Ok(vec![
        AT_SWATD_OFF.to_string(),
        AT_ACTIVATE.to_string(),
        AT_SWATD_ON.to_string(),
        preconfg_command(&csc),
        AT_CFUN_REBOOT.to_string(),
    ])
}

/// Outcome of a CSC change: one entry per command that was sent, in order.
/// The run stops at the first command whose reply is not OK, so a short
/// list means "aborted here" — the reboot command is never sent after a
/// failure.
#[derive(Debug, Clone)]
pub struct CscChangeOutcome {
    /// The CSC code that was requested (kept for the record;
    /// the log lines carry the per-command results).
    #[allow(dead_code)]
    pub csc: String,
    /// Per-command results, in send order.
    pub steps: Vec<AtResult>,
    /// True only if all five commands answered OK.
    pub completed: bool,
}

/// Sends the CSC-change sequence on the modem port. `port`: `Some(name)`
/// opens that port by name, `None` auto-picks the single Samsung modem port
/// (same rule as the FRP AT flow and suddlemod: several candidates is an
/// error, never a blind first pick).
///
/// Prerequisites (caller's job to check and to tell the user): phone in
/// normal mode, `*#0*#` dialled first, modem port visible. The reply status
/// only classifies the reply text (OK / ERROR / no terminal): it does NOT
/// prove the CSC changed. Only re-reading `ro.csc.sales_code` after the
/// reboot (via `read_adb_info`) proves it.
pub fn change_csc_via_at(
    port: Option<&str>,
    csc: &str,
) -> Result<(String, CscChangeOutcome), ChannelError> {
    let csc = validate_csc_code(csc).map_err(ChannelError::Protocol)?;
    let mut session = match port {
        Some(name) => FrpAtSession::open_named(name),
        None => FrpAtSession::open(),
    }?;
    let port_name = session.port_name().to_string();
    let commands = build_csc_sequence(&csc).map_err(ChannelError::Protocol)?;
    let mut steps = Vec::with_capacity(commands.len());
    let mut completed = true;
    for command in &commands {
        let result = session.send(command)?;
        let ok = result.status == AtStatus::Success;
        steps.push(result);
        if !ok {
            // Abort here: never send the reboot after a failed step,
            // and never send PRECONFG after a failed setup command.
            completed = false;
            break;
        }
        thread::sleep(CSC_COMMAND_DELAY);
    }
    Ok((
        port_name,
        CscChangeOutcome {
            csc,
            steps,
            completed,
        },
    ))
}

/// Renders the outcome for the console/GUI log: the classified one-liner
/// per command plus the raw reply verbatim, plus the explicit warning that
/// OK replies do NOT confirm the CSC changed — only the sales code read
/// after the reboot does.
pub fn format_csc_outcome(outcome: &CscChangeOutcome) -> String {
    let mut text = String::new();
    for step in &outcome.steps {
        let status = match step.status {
            AtStatus::Success => "OK",
            AtStatus::Failure => "FAIL",
            AtStatus::Indeterminate => "UNCONFIRMED",
        };
        let raw = if step.reply.trim().is_empty() {
            "(no reply bytes)".to_string()
        } else {
            step.reply.trim_end().to_string()
        };
        text.push_str(&format!(
            "{} -> {status}\nraw reply:\n{raw}\n",
            step.command
        ));
    }
    if outcome.completed {
        text.push_str(
            "All 5 commands answered OK and the phone was asked to reboot. \
             This does NOT confirm the CSC changed: after the reboot, read the \
             device info again and check the sales code.",
        );
    } else {
        text.push_str(
            "Aborted at the first command that did not answer OK. The reboot \
             command was NOT sent. Check the reply above and the phone state \
             before retrying.",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_accepts_three_uppercase_letters() {
        assert_eq!(validate_csc_code("THL"), Ok("THL".to_string()));
        assert_eq!(validate_csc_code("XAU"), Ok("XAU".to_string()));
        assert_eq!(validate_csc_code("  TMB  "), Ok("TMB".to_string()));
    }

    #[test]
    fn validate_rejects_wrong_length() {
        assert!(validate_csc_code("").is_err());
        assert!(validate_csc_code("TH").is_err());
        assert!(validate_csc_code("THLL").is_err());
    }

    #[test]
    fn validate_rejects_lowercase_and_symbols() {
        // Lowercase is rejected, not silently fixed: what is sent must
        // be what the technician saw.
        assert!(validate_csc_code("thl").is_err());
        assert!(validate_csc_code("T-L").is_err());
        assert!(validate_csc_code("T L").is_err());
    }

    #[test]
    fn sequence_is_the_five_repo_commands_in_order() {
        let seq = build_csc_sequence("THL").expect("THL is valid");
        assert_eq!(
            seq,
            vec![
                "AT+SWATD=0",
                "AT+ACTIVATE=0,0,0",
                "AT+SWATD=1",
                "AT+PRECONFG=2,THL",
                "AT+CFUN=1,1",
            ]
        );
    }

    #[test]
    fn sequence_rejects_an_invalid_code() {
        assert!(build_csc_sequence("xx").is_err());
    }

    #[test]
    fn format_completed_outcome_warns_that_ok_is_not_proof() {
        let outcome = CscChangeOutcome {
            csc: "THL".to_string(),
            steps: vec![AtResult {
                command: AT_CFUN_REBOOT.to_string(),
                reply: "AT+CFUN=1,1\r\nOK\r\n".to_string(),
                status: AtStatus::Success,
            }],
            completed: true,
        };
        let text = format_csc_outcome(&outcome);
        assert!(text.contains("does NOT confirm the CSC changed"));
        assert!(text.contains("sales code"));
    }

    #[test]
    fn format_aborted_outcome_says_the_reboot_was_not_sent() {
        let outcome = CscChangeOutcome {
            csc: "THL".to_string(),
            steps: vec![AtResult {
                command: preconfg_command("THL"),
                reply: "AT+PRECONFG=2,THL\r\nERROR\r\n".to_string(),
                status: AtStatus::Failure,
            }],
            completed: false,
        };
        let text = format_csc_outcome(&outcome);
        assert!(text.contains("reboot command was NOT sent"));
    }
}

//! Samsung MTK mode switching: Download <-> BROM <-> Normal.
//!
//! HONEST HEADER — read this first. The Alephgsm repo
//! `samsung-download-mode-to-brom-and-brom-to-normal` contains NO code and
//! NO protocol: its README (the only file) only claims an algorithm that
//! switches a Samsung MTK phone from Download mode to BROM and back, says
//! it "performs calculations based on the data it receives from the device",
//! and points at a blog page that sells the source code. Nothing in this
//! file comes from that repo, because there is nothing to take from it.
//!
//! What this file IS: the two mode-switch directions written as ordered
//! steps that call ONLY functions ALEJA already has, so the coordinator can
//! see exactly what is covered and where the gap is:
//!
//!   Normal -> Download:  `samsung::suddlemod::reboot_to_download_via_at`
//!                        (`AT+SUDDLMOD=0,0`, verified on a real A125U1).
//!   Download mode:       `samsung::odin` session (ODIN/LOKE, PIT, DVIF info).
//!   Download -> BROM:    *** THE GAP ***. No public protocol exists in the
//!                        reviewed repo. The known working route is the
//!                        testpoint (back cover off, short the BROM point),
//!                        then the MTK flow below. Do NOT invent a packet
//!                        sequence for this step.
//!   BROM -> work:        `mtk` BROM handshake + SEND_DA / SEND_AUTH
//!                        (`mtk/mod.rs`), USB or serial
//!                        (`mtk/transport_detect.rs`).
//!   BROM -> Normal:      `DaChainSession::finish()` reboots in Normal mode
//!                        (`mtk/da_chain.rs:472`), as `patch_misc` already does.
//!
//! Wiring: none — this module has no behaviour to wire. If the coordinator
//! wants a visible entry, it is a console/GUI action that prints the step
//! list (same pattern as `suddlemod_reboot_job`), and the Download -> BROM
//! step must be shown as unavailable-without-testpoint until the paywalled
//! algorithm is bought (see the report, "para hacerlo Lachi" entry) or
//! another public method is verified.

/// One step of a mode-switch direction: what to do, and which ALEJA
/// function already does it (or that the step is unavailable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeSwitchStep {
    /// Short label, e.g. "Reboot to Download mode".
    pub label: &'static str,
    /// Which existing ALEJA function performs it, or empty if none.
    pub aleja_function: &'static str,
    /// True when ALEJA cannot do this step today.
    pub unavailable: bool,
    /// What the technician must do instead when the step is unavailable.
    pub manual_fallback: &'static str,
}

/// Normal -> Download -> (BROM) — the "go" direction. Step 2 is the gap:
/// ALEJA can put the phone in Download mode and can talk BROM once the
/// phone is there, but the Download -> BROM jump itself has no implemented
/// path without the testpoint.
pub fn download_to_brom_steps() -> Vec<ModeSwitchStep> {
    vec![
        ModeSwitchStep {
            label: "Reboot the phone from normal mode into Download mode",
            aleja_function: "samsung::suddlemod::reboot_to_download_via_at",
            unavailable: false,
            manual_fallback: "",
        },
        ModeSwitchStep {
            label: "Switch from Download mode to BROM mode",
            aleja_function: "",
            unavailable: true,
            manual_fallback: "Testpoint: power off, open the back cover, short \
                the BROM testpoint while connecting USB, then use the MTK BROM \
                flow. The Alephgsm download-to-BROM algorithm is paywalled \
                (no public source) and is NOT implemented here.",
        },
        ModeSwitchStep {
            label: "Open the MTK BROM session (handshake, chip info)",
            aleja_function: "mtk::transport_detect::wait_for_mtk_port + BromSession handshake",
            unavailable: false,
            manual_fallback: "",
        },
    ]
}

/// BROM -> Normal — the "return" direction. Fully covered by existing code:
/// finishing a DA session reboots the phone in Normal mode.
pub fn brom_to_normal_steps() -> Vec<ModeSwitchStep> {
    vec![
        ModeSwitchStep {
            label: "Finish the DA session, rebooting in Normal mode",
            aleja_function: "mtk::da_chain::DaChainSession::finish (DaBootMode::Normal)",
            unavailable: false,
            manual_fallback: "",
        },
        ModeSwitchStep {
            label: "Confirm the phone boots normally (ADB / device info)",
            aleja_function: "adb::device_info::read_adb_info",
            unavailable: false,
            manual_fallback: "",
        },
    ]
}

/// Renders a direction as plain lines for the console/GUI log, marking the
/// unavailable step explicitly instead of hiding it.
pub fn format_steps(direction: &str, steps: &[ModeSwitchStep]) -> String {
    let mut text = format!("{direction}:\n");
    for (index, step) in steps.iter().enumerate() {
        if step.unavailable {
            text.push_str(&format!(
                "{}. [NOT AVAILABLE] {}\n   Manual fallback: {}\n",
                index + 1,
                step.label,
                step.manual_fallback
            ));
        } else {
            text.push_str(&format!(
                "{}. {} ({})\n",
                index + 1,
                step.label,
                step.aleja_function
            ));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_to_brom_marks_the_jump_as_the_only_gap() {
        let steps = download_to_brom_steps();
        assert_eq!(steps.len(), 3);
        let unavailable: Vec<_> = steps.iter().filter(|s| s.unavailable).collect();
        assert_eq!(unavailable.len(), 1);
        assert!(unavailable[0].label.contains("Download mode to BROM"));
        assert!(unavailable[0].manual_fallback.contains("Testpoint"));
    }

    #[test]
    fn brom_to_normal_is_fully_covered() {
        let steps = brom_to_normal_steps();
        assert!(!steps.is_empty());
        assert!(steps.iter().all(|s| !s.unavailable));
        assert!(steps[0]
            .aleja_function
            .contains("DaChainSession::finish"));
    }

    #[test]
    fn format_marks_unavailable_steps_instead_of_hiding_them() {
        let text = format_steps("Download -> BROM", &download_to_brom_steps());
        assert!(text.contains("[NOT AVAILABLE]"));
        assert!(text.contains("Testpoint"));
    }
}

//! Terminal modes that only Windows terminals implement.
//!
//! Windows Terminal and ConPTY define Win32 input reporting as private mode
//! 9001. With the mode on, the console translates key input into
//! `CSI Vk;Sc;Uc;Kd;Cs;Rc _` records that a VT editor such as vim or nano
//! cannot read, which breaks Enter and Backspace. ConPTY can also report the
//! mode as on while handing an application ordinary VT input
//! (microsoft/terminal#17737).
//!
//! Baton reads console input records directly through crossterm, so it never
//! needs the mode. It turns the mode off before the first frame and again
//! before every editor or login handoff. Other terminals ignore an unknown
//! private mode, so the same byte sequence is safe on every platform and the
//! handoff path is testable off Windows.

/// The DEC private-mode escape that turns Win32 input reporting off.
pub(crate) const WIN32_INPUT_REPORTING_DISABLE: &[u8] = b"\x1b[?9001l";

/// Write the disable sequence and flush so it reaches the terminal before an
/// editor starts reading.
pub(crate) fn disable_input_reporting_to<W: std::io::Write>(out: &mut W) -> std::io::Result<()> {
    out.write_all(WIN32_INPUT_REPORTING_DISABLE)?;
    out.flush()
}

/// Turn Win32 input reporting off for the terminal Baton owns.
pub fn disable_input_reporting() -> std::io::Result<()> {
    disable_input_reporting_to(&mut std::io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disable_sequence_is_the_win32_input_mode_off_escape() {
        // https://github.com/microsoft/terminal/issues/17737: enabling 9001
        // breaks Enter and Backspace in VT editors, so the off bytes are exact.
        assert_eq!(WIN32_INPUT_REPORTING_DISABLE, b"\x1b[?9001l");
    }

    #[test]
    fn disabled_reporting_is_written_once_and_flushed() {
        let mut out = Vec::new();
        disable_input_reporting_to(&mut out).unwrap();
        assert_eq!(out, b"\x1b[?9001l");
    }
}

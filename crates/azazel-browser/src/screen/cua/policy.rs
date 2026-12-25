//! The driver's own permission policy: it refuses, by itself, every tool that [`Tool`] does not
//! name, and the arguments that widen what a call reaches.

use std::fmt::Write;

use super::calls::Tool;

/// Arguments no call may carry: the whole desktop as a target, and files the driver would write.
const ABSENT: [&str; 4] = ["scope", "target", "screenshot_out_file", "debug_image_out"];

/// The policy file's YAML. Without `foreground`, input may only be delivered in the background.
pub fn policy(foreground: bool) -> String {
    let mut yaml = String::from("allow:\n  rules:\n");
    for tool in Tool::ALL {
        let _ = writeln!(yaml, "    - tool: {}\n      constraints:", tool.name());
        // An argument that is absent passes; one that is present is in no list of values.
        for argument in ABSENT {
            let _ = writeln!(yaml, "        {argument}: {{ optional: true, allowed: [] }}");
        }
        if !foreground {
            yaml.push_str("        delivery_mode: { optional: true, allowed: [background] }\n");
        }
    }
    yaml
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKGROUND: &str = r"allow:
  rules:
    - tool: list_windows
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: get_window_state
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: click
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: double_click
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: right_click
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: type_text
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: set_value
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: press_key
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: hotkey
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: scroll
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: drag
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
    - tool: end_session
      constraints:
        scope: { optional: true, allowed: [] }
        target: { optional: true, allowed: [] }
        screenshot_out_file: { optional: true, allowed: [] }
        debug_image_out: { optional: true, allowed: [] }
        delivery_mode: { optional: true, allowed: [background] }
";

    /// The driver enforces this text, so every character of it counts.
    #[test]
    fn the_policy_says_exactly_this() {
        assert_eq!(policy(false), BACKGROUND);
        let delivery = "        delivery_mode: { optional: true, allowed: [background] }\n";
        assert_eq!(policy(true), BACKGROUND.replace(delivery, ""));
    }
}

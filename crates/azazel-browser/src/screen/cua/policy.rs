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

// SPDX-License-Identifier: GPL-2.0-only
//! Minimal faithful `getopt_long` emulation for the HWS tools.
//!
//! Mirrors glibc getopt_long semantics used by the C tools:
//! - long options match exactly or by unique prefix (abbreviations accepted);
//! - `--opt=value` and `--opt value` forms for required arguments;
//! - optional arguments are only taken from the same element (`--opt=value`),
//!   never from the next argv element;
//! - short-option clusters (`-Ar`) with attached values (`-s5`);
//! - `--` terminator; a lone `-` is a positional;
//! - glibc's exact stderr diagnostics (canonical option name in
//!   requires-argument / doesn't-allow messages, possibilities listed in
//!   table order for ambiguous prefixes).
//!
//! The caller prints usage itself: `Err(code)` means getopt returned '?'
//! (diagnostic already printed) and the C `default:` case runs;
//! `Ok(Some(code))` is an early exit requested from inside `on_opt`.

/// Argument kind of an option (getopt_long `has_arg`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArgKind {
    None,
    Required,
    Optional,
}

/// One entry of the long-option table.
pub struct OptSpec {
    pub long: &'static str,
    pub short: Option<u8>,
    pub arg: ArgKind,
}

/// What `on_opt` asks the parser to do next.
pub enum Action {
    Continue,
    /// Stop parsing and exit the process with this code (C: `return` from
    /// inside the getopt loop).
    Exit(u8),
}

/// Parse `args` (including argv[0]) against `specs`.
///
/// `on_opt` receives the spec index and the option value (`None` for
/// no-argument options and optional arguments given without `=`).
/// `on_positional` receives each non-option element in order (glibc permutes
/// them behind the options; the C tools take the first as the BDF).
///
/// `on_optional_peek` replicates the C tools' manual optind peeking after an
/// optional-argument long option given without `=`: it is called with the
/// spec index and the next argv element; returning true consumes that element
/// as the option value (C: `optarg = argv[optind++]`). Pass a no-op returning
/// false when the C code does not peek.
///
/// Returns `Ok(None)` when parsing finished, `Ok(Some(code))` when `on_opt`
/// requested an early exit, or `Err(code)` after printing a glibc-style
/// diagnostic (caller prints usage and exits with `code`).
pub fn getopt_long(
    args: &[String],
    argv0: &str,
    specs: &[OptSpec],
    on_opt: &mut dyn FnMut(usize, Option<String>) -> Action,
    on_positional: &mut dyn FnMut(&str),
    on_optional_peek: &mut dyn FnMut(usize, &str) -> bool,
) -> Result<Option<u8>, u8> {
    let mut i = 1usize;
    let mut terminated = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if !terminated && arg == "--" {
            terminated = true;
            i += 1;
            continue;
        }
        if !terminated && arg.starts_with("--") && arg.len() > 2 {
            let (name, inline_val) = match arg.split_once('=') {
                Some((n, v)) => (&n[2..], Some(v.to_string())),
                None => (&arg[2..], None),
            };
            // Exact match wins; otherwise glibc accepts a unique prefix.
            let exact = specs.iter().position(|s| s.long == name);
            let idx = match exact {
                Some(idx) => idx,
                None => {
                    let matches: Vec<usize> = specs
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.long.starts_with(name))
                        .map(|(idx, _)| idx)
                        .collect();
                    match matches.len() {
                        0 => {
                            eprintln!("{}: unrecognized option '{}'", argv0, arg);
                            return Err(2);
                        }
                        1 => matches[0],
                        _ => {
                            let mut msg =
                                format!("{}: option '{}' is ambiguous; possibilities:", argv0, arg);
                            for idx in matches {
                                msg.push_str(&format!(" '--{}'", specs[idx].long));
                            }
                            eprintln!("{}", msg);
                            return Err(2);
                        }
                    }
                }
            };
            let spec = &specs[idx];
            let value = match spec.arg {
                ArgKind::None => {
                    if inline_val.is_some() {
                        // glibc prints the canonical option name here, not
                        // the abbreviation the user typed.
                        eprintln!(
                            "{}: option '--{}' doesn't allow an argument",
                            argv0, spec.long
                        );
                        return Err(2);
                    }
                    None
                }
                ArgKind::Required => match inline_val {
                    Some(v) => Some(v),
                    None if i + 1 < args.len() => {
                        i += 1;
                        Some(args[i].clone())
                    }
                    None => {
                        eprintln!("{}: option '--{}' requires an argument", argv0, spec.long);
                        return Err(2);
                    }
                },
                // Optional long arguments come only from the same element,
                // unless the C tool's manual optind peek consumes the next
                // element (glibc itself never does).
                ArgKind::Optional => match inline_val {
                    Some(v) => Some(v),
                    None if i + 1 < args.len() && on_optional_peek(idx, &args[i + 1]) => {
                        i += 1;
                        Some(args[i].clone())
                    }
                    None => None,
                },
            };
            if let Action::Exit(code) = on_opt(idx, value) {
                return Ok(Some(code));
            }
        } else if !terminated && arg.starts_with('-') && arg.len() > 1 {
            // Short-option cluster: "-Ar", "-s5", "-s 5".
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut k = 0usize;
            while k < chars.len() {
                let c = chars[k];
                let idx = match specs.iter().position(|s| s.short == Some(c as u8)) {
                    Some(idx) => idx,
                    None => {
                        eprintln!("{}: invalid option -- '{}'", argv0, c);
                        return Err(2);
                    }
                };
                let spec = &specs[idx];
                match spec.arg {
                    ArgKind::None => {
                        if let Action::Exit(code) = on_opt(idx, None) {
                            return Ok(Some(code));
                        }
                        k += 1;
                    }
                    ArgKind::Required => {
                        let rest: String = chars[k + 1..].iter().collect();
                        let value = if !rest.is_empty() {
                            Some(rest)
                        } else if i + 1 < args.len() {
                            i += 1;
                            Some(args[i].clone())
                        } else {
                            eprintln!("{}: option requires an argument -- '{}'", argv0, c);
                            return Err(2);
                        };
                        if let Action::Exit(code) = on_opt(idx, value) {
                            return Ok(Some(code));
                        }
                        break; // value consumed the rest of the cluster
                    }
                    ArgKind::Optional => {
                        // Optional short arguments come only from the rest of
                        // the cluster, never from the next element.
                        let rest: String = chars[k + 1..].iter().collect();
                        let value = if rest.is_empty() { None } else { Some(rest) };
                        if let Action::Exit(code) = on_opt(idx, value) {
                            return Ok(Some(code));
                        }
                        break;
                    }
                }
            }
        } else {
            on_positional(arg);
        }
        i += 1;
    }
    Ok(None)
}

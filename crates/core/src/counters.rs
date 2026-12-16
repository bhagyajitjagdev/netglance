//! Reading `/proc/net/dev`: each interface's received and sent bytes.
//!
//! The file has two header lines, then one line per interface:
//! `name: rx_bytes rx_packets ... (8 receive fields) tx_bytes tx_packets ...`.
//! A name of 15 characters touches the colon, so lines are split at the
//! first colon (names cannot contain one). Evidence: network 2.2.

use std::collections::BTreeMap;

/// Received and sent bytes of one interface, as the kernel counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counters {
    pub rx: u64,
    pub tx: u64,
}

/// The receive block has 8 fields and the transmit block 8 more.
const FIELDS: usize = 16;
/// Position of the transmit byte count among the fields.
const TX_BYTES: usize = 8;

/// Parses the text of `/proc/net/dev` into interface name to counters.
///
/// A line that does not parse is skipped, never read as zero: a zero would
/// look like a counter reset and add the whole counter again.
pub fn parse_proc_net_dev(text: &str) -> BTreeMap<String, Counters> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        // The header lines have no colon.
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < FIELDS {
            continue;
        }
        let (Ok(rx), Ok(tx)) = (fields[0].parse::<u64>(), fields[TX_BYTES].parse::<u64>()) else {
            continue;
        };
        out.insert(name.to_owned(), Counters { rx, tx });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Inter-|   Receive                                                |  Transmit\n \
         face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n";

    fn line(name: &str, rx: u64, tx: u64) -> String {
        format!("{name}: {rx} 1 0 0 0 0 0 0 {tx} 1 0 0 0 0 0 0\n")
    }

    #[test]
    fn reads_this_machines_file() {
        let parsed = parse_proc_net_dev(include_str!("../fixtures/proc-net-dev-fedora44.txt"));
        assert_eq!(
            parsed.keys().collect::<Vec<_>>(),
            ["enp7s0f1", "lo", "wlp0s20f3"]
        );
        assert_eq!(
            parsed["lo"],
            Counters {
                rx: 1_153_890,
                tx: 1_153_890
            }
        );
        assert_eq!(parsed["enp7s0f1"], Counters { rx: 0, tx: 0 });
        assert_eq!(
            parsed["wlp0s20f3"],
            Counters {
                rx: 742_475_613,
                tx: 158_119_225
            }
        );
    }

    #[test]
    fn a_fifteen_character_name_touching_the_colon() {
        let text = format!("{HEADER}abcdefghijklmno:12 1 0 0 0 0 0 0 34 1 0 0 0 0 0 0\n");
        let parsed = parse_proc_net_dev(&text);
        assert_eq!(parsed["abcdefghijklmno"], Counters { rx: 12, tx: 34 });
    }

    #[test]
    fn values_up_to_the_64_bit_limit() {
        let text = format!("{HEADER}{}", line("eth0", u64::MAX, u64::MAX - 1));
        assert_eq!(
            parse_proc_net_dev(&text)["eth0"],
            Counters {
                rx: u64::MAX,
                tx: u64::MAX - 1
            }
        );
    }

    #[test]
    fn a_value_past_the_64_bit_limit_skips_the_line() {
        let text = format!(
            "{HEADER}eth0: 18446744073709551616 1 0 0 0 0 0 0 5 1 0 0 0 0 0 0\n{}",
            line("eth1", 1, 2)
        );
        let parsed = parse_proc_net_dev(&text);
        assert!(!parsed.contains_key("eth0"));
        assert_eq!(parsed["eth1"], Counters { rx: 1, tx: 2 });
    }

    #[test]
    fn a_truncated_line_is_skipped_not_read_as_zero() {
        let text = format!("{HEADER}eth0: 100 1 0 0\n{}", line("eth1", 7, 8));
        let parsed = parse_proc_net_dev(&text);
        assert!(!parsed.contains_key("eth0"));
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn a_line_with_a_word_where_a_number_belongs_is_skipped() {
        let text = format!("{HEADER}eth0: abc 1 0 0 0 0 0 0 5 1 0 0 0 0 0 0\n");
        assert!(parse_proc_net_dev(&text).is_empty());
    }

    #[test]
    fn empty_input_and_headers_alone_give_nothing() {
        assert!(parse_proc_net_dev("").is_empty());
        assert!(parse_proc_net_dev(HEADER).is_empty());
    }

    #[test]
    fn a_line_without_a_name_is_skipped() {
        let text = format!("{HEADER}   : 1 1 0 0 0 0 0 0 2 1 0 0 0 0 0 0\n");
        assert!(parse_proc_net_dev(&text).is_empty());
    }
}

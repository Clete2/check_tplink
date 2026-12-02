use anyhow::{anyhow, Error};
use lazy_static::lazy_static;
use regex::Regex;

#[derive(PartialEq, Eq, Debug, Clone)]
pub struct TPLinkStats {
    pub port_statistics: Vec<PortStatistic>,
}

#[derive(PartialEq, Eq, Debug, Clone)]
pub struct PortStatistic {
    pub port_number: u8,
    pub enabled: bool,
    pub link_status: LinkStatus,
    pub tx_good_packets: u128,
    pub tx_bad_packets: u128,
    pub rx_good_packets: u128,
    pub rx_bad_packets: u128,
}

#[derive(PartialEq, Eq, Debug, Clone)]
pub enum LinkStatus {
    Down,
    Auto,
    TenHalf,
    TenFull,
    OneHundredHalf,
    OneHundredFull,
    OneThousandFull,
    Empty,
}

lazy_static! {
    static ref NUM_PORTS: Regex =
        Regex::new(r"max_port_num\s*[=:]\s*(\d+)").expect("Port number regex did not compile.");
    static ref STATE: Regex =
        Regex::new(r"state\s*:\s*\[(.*?)\]").expect("State regex did not compile.");
    static ref LINK_STATUS: Regex =
        Regex::new(r"link_status\s*:\s*\[(.*?)\]").expect("Link status regex did not compile.");
    static ref PACKETS: Regex =
        Regex::new(r"pkts\s*:\s*\[(.*?)\]").expect("Packet count regex did not compile.");
}

/// Returns the first capture group of `re` in `body`, or a descriptive error
/// that includes the beginning of the response to ease debugging.
fn capture<'a>(re: &Regex, body: &'a str, what: &str) -> Result<&'a str, Error> {
    re.captures(body)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .ok_or_else(|| {
            anyhow!(
                "Could not find {} in switch response. Response starts with: {}",
                what,
                response_excerpt(body)
            )
        })
}

/// A short, single-line excerpt of an HTTP response body for error messages.
pub fn response_excerpt(body: &str) -> String {
    let flat: String = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() {
        return "<empty response>".to_string();
    }
    let mut excerpt: String = flat.chars().take(300).collect();
    if flat.chars().count() > 300 {
        excerpt.push_str("...");
    }
    excerpt
}

impl TryInto<TPLinkStats> for String {
    type Error = Error;

    fn try_into(self) -> Result<TPLinkStats, Self::Error> {
        let num_ports: usize = capture(&NUM_PORTS, &self, "port count (max_port_num)")?
            .parse()?;

        let states: Vec<bool> = capture(&STATE, &self, "port states (state:[...])")?
            .split(',')
            .filter_map(|s| match s.trim() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            })
            .collect();

        let link_statuses: Vec<u8> = capture(&LINK_STATUS, &self, "link statuses (link_status:[...])")?
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();

        if states.len() < num_ports || link_statuses.len() < num_ports {
            return Err(anyhow!(
                "Got {} states and {} link statuses, expected at least {} each. Issue with capturing.",
                states.len(),
                link_statuses.len(),
                num_ports
            ));
        }

        let packet_counts: Vec<u128> = capture(&PACKETS, &self, "packet counters (pkts:[...])")?
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        if packet_counts.len() < num_ports * 4 {
            return Err(anyhow!(format!(
                "Expected >= {} packet counts for {} ports, but got {}.",
                num_ports * 4,
                num_ports,
                packet_counts.len()
            )));
        }

        let mut port_statistics = vec![];
        for index in 0..num_ports {
            let port_number: u8 = (index + 1)
                .try_into()
                .map_err(|_| anyhow!("Port number {} out of range.", index + 1))?;
            port_statistics.push(PortStatistic {
                port_number,
                enabled: states[index],
                link_status: link_statuses[index].into(),
                tx_good_packets: packet_counts[index * 4],
                tx_bad_packets: packet_counts[index * 4 + 1],
                rx_good_packets: packet_counts[index * 4 + 2],
                rx_bad_packets: packet_counts[index * 4 + 3],
            })
        }

        Ok(TPLinkStats { port_statistics })
    }
}

impl LinkStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkStatus::Down => "Link Down",
            LinkStatus::Auto => "Auto",
            LinkStatus::TenHalf => "10Half",
            LinkStatus::TenFull => "10Full",
            LinkStatus::OneHundredHalf => "100Half",
            LinkStatus::OneHundredFull => "100Full",
            LinkStatus::OneThousandFull => "1000Full",
            LinkStatus::Empty => "",
        }
    }

    pub fn as_int(&self) -> u16 {
        match self {
            LinkStatus::Down => 0,
            LinkStatus::Auto => 1,
            LinkStatus::TenHalf => 5,
            LinkStatus::TenFull => 10,
            LinkStatus::OneHundredHalf => 50,
            LinkStatus::OneHundredFull => 100,
            LinkStatus::OneThousandFull => 1000,
            LinkStatus::Empty => 0,
        }
    }

    pub fn is_connected(&self) -> bool {
        !matches!(
            self,
            LinkStatus::Down | LinkStatus::Auto | LinkStatus::Empty
        )
    }
}

impl From<u8> for LinkStatus {
    fn from(val: u8) -> Self {
        match val {
            0 => LinkStatus::Down,
            1 => LinkStatus::Auto,
            2 => LinkStatus::TenHalf,
            3 => LinkStatus::TenFull,
            4 => LinkStatus::OneHundredHalf,
            5 => LinkStatus::OneHundredFull,
            6 => LinkStatus::OneThousandFull,
            _ => LinkStatus::Empty,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<script>
var max_port_num = 2;
var all_info = {
state:[1,0,0,0],
link_status:[6,0,0,0],
pkts:[10,1,20,2,30,3,40,4,0,0]
};
</script>"#;

    #[test]
    fn parses_sample() {
        let stats: TPLinkStats = SAMPLE.to_string().try_into().unwrap();
        assert_eq!(stats.port_statistics.len(), 2);
        assert!(stats.port_statistics[0].enabled);
        assert_eq!(stats.port_statistics[0].link_status, LinkStatus::OneThousandFull);
        assert_eq!(stats.port_statistics[1].tx_good_packets, 30);
        assert_eq!(stats.port_statistics[1].rx_bad_packets, 4);
    }

    #[test]
    fn missing_port_number_is_error_not_panic() {
        let res: Result<TPLinkStats, _> = "<html>login page</html>".to_string().try_into();
        let err = res.unwrap_err().to_string();
        assert!(err.contains("max_port_num"), "{}", err);
        assert!(err.contains("login page"), "{}", err);
    }
}

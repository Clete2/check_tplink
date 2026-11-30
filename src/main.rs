extern crate lazy_static;

use std::collections::HashMap;

use anyhow::{anyhow, Error};
use check_tplink::tplink_stats::{response_excerpt, TPLinkStats};
use clap::Parser;
use reqwest::Client;

// Ref: https://nagios-plugins.org/doc/guidelines.html#AEN200
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// TP Link switch hostname
    #[arg(short = 'H', long, env = "TPLINK_HOSTNAME")]
    hostname: String,

    /// Username
    #[arg(short, long, env = "TPLINK_LOGNAME", default_value = "admin")]
    logname: String,

    /// Authentication password
    #[arg(short, long, env = "TPLINK_AUTHENTICATION", help = "Password. If not provided, will read from the file specified in --password-file.")]
    authentication: Option<String>,

    /// Password file path
    #[arg(short, long, env = "TPLINK_PASSWORD_FILE", default_value = ".tplink", help = "File to read password from if --authentication is not provided.")]
    password_file: Option<String>,
}

#[tokio::main]
async fn main() {
    match process().await {
        Ok(result) => {
            println!("{}", result);
        }
        Err(error) => {
            // Nagios plugin guidelines: one line of output, exit code 3 = UNKNOWN
            println!("UNKNOWN: {:#}", error);
            std::process::exit(3);
        }
    }
}

async fn process() -> Result<String, Error> {
    let args = Args::parse();

    let password = if let Some(authentication) = args.authentication {
        authentication
    } else if let Some(password_file) = args.password_file {
        std::fs::read_to_string(&password_file)
            .map_err(|_| anyhow!("No password provided and could not read password from file: {}", password_file))?
            .trim()
            .to_string()
    } else {
        return Err(anyhow!("No password provided via --authentication or --password-file"));
    };

    let response = get_statistics(&args.hostname, &args.logname, &password).await?;

    let status: TPLinkStats = response.try_into()?;
    let status = status.port_statistics;

    let mut total_good_tx: u128 = 0;
    let mut total_bad_tx: u128 = 0;
    let mut total_good_rx: u128 = 0;
    let mut total_bad_rx: u128 = 0;
    let total_ports = status.len();

    let mut num_ports_connected = 0;
    for s in &status {
        if s.link_status.is_connected() {
            num_ports_connected += 1;
        }
    }

    let mut response = format!(
        "OK: ports connected: {}/{} |",
        num_ports_connected, total_ports
    );

    for stat in status.into_iter() {
        let port_name = format!(" Port{}", stat.port_number);
        let link_speed_bytes = (stat.link_status.as_int() as usize / 8) * 1000 * 1000; // Megabits to bytes

        response.push_str(&format!("{}Enabled={}", &port_name, stat.enabled as u8));
        response.push_str(&format!("{}LinkSpeed={}B", &port_name, link_speed_bytes));
        response.push_str(&format!("{}GoodTX={}c", &port_name, stat.tx_good_packets));
        response.push_str(&format!("{}BadTX={}c", &port_name, stat.tx_bad_packets));
        response.push_str(&format!("{}GoodRX={}c", &port_name, stat.rx_good_packets));
        response.push_str(&format!("{}BadRX={}c", &port_name, stat.rx_bad_packets));

        total_good_tx += stat.tx_good_packets;
        total_bad_tx += stat.tx_bad_packets;
        total_good_rx += stat.rx_good_packets;
        total_bad_rx += stat.rx_bad_packets;
    }

    response.push_str(&format!(
        " TotalGoodTX={}c TotalBadTX={}c TotalGoodRX={}c TotalBadRX={}c PortsConnected={} TotalPorts={}",
        total_good_tx, total_bad_tx, total_good_rx, total_bad_rx, num_ports_connected, total_ports
    ));

    Ok(response)
}

async fn login(
    client: &Client,
    hostname: &str,
    username: &str,
    password: &str,
) -> Result<(), Error> {
    let mut params = HashMap::new();
    params.insert("username", username);
    params.insert("password", password);
    params.insert("cpassword", "");
    params.insert("logon", "Login");

    let response = client
        .post(format!("http://{}/logon.cgi", hostname))
        .form(&params)
        .send()
        .await?;

    let response = response.text().await?;

    check_logon_response(&response)
}

/// The switch answers the login with a page containing
/// `var logonInfo = new Array(<errType>, ...)`. errType 0 only means "no error";
/// the plain login page carries it too, so success is verified afterwards by
/// fetching the statistics page.
fn check_logon_response(response: &str) -> Result<(), Error> {
    let Some(pos) = response.find("logonInfo") else {
        return Err(anyhow!(
            "Could not login: unexpected response from switch: {}",
            response_excerpt(response)
        ));
    };

    let err_type: Option<u32> = response[pos..]
        .split_once('(')
        .and_then(|(_, rest)| rest.split(|c: char| c == ',' || c == ')').next())
        .and_then(|v| v.trim().parse().ok());

    match err_type {
        None | Some(0) => Ok(()),
        Some(1) => Err(anyhow!("Could not login: user name or password is wrong.")),
        Some(2) => Err(anyhow!("Could not login: user is not allowed to login.")),
        Some(3) | Some(4) => Err(anyhow!(
            "Could not login: maximum number of logged in users reached."
        )),
        Some(5) => Err(anyhow!("Could not login: the session timed out.")),
        Some(6) => Err(anyhow!(
            "Could not login: the switch requires a password change. Log in once via the web interface and set a new password."
        )),
        Some(code) => Err(anyhow!("Could not login: switch returned error code {}.", code)),
    }
}

async fn get_statistics(hostname: &str, username: &str, password: &str) -> Result<String, Error> {
    // Newer firmware versions keep the session in a cookie
    // Newer firmware versions only serve pages to requests with a Referer
    // pointing at the switch itself; otherwise the login page is returned.
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::REFERER,
        reqwest::header::HeaderValue::from_str(&format!("http://{}/", hostname))?,
    );
    // The switch's embedded web server expects title-case header names
    // ("Cookie:" instead of "cookie:") and a User-Agent, like a browser sends.
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .default_headers(headers)
        .http1_title_case_headers()
        .user_agent(concat!("check_tplink/", env!("CARGO_PKG_VERSION")))
        .build()?;

    // I'd rather try and get the data in the beginning than login each time
    // The assumption here is that this script is run on a cron basis
    // and almost always the user will already be logged in (see comment below)
    let response = client
        .get(format!("http://{}/PortStatisticsRpm.htm", hostname))
        .send()
        .await?
        .text()
        .await?;

    // TPLink is very insecure and does not even require cookies to login
    // if you logged in from this IP before and it remembers you then you will
    // stay logged in for some time.
    if response.contains("max_port_num") {
        return Ok(response);
    }

    // Newer firmware (e.g. 1.0.0 Build 20230218) tracks the session with the
    // H_P_SSID cookie: fetch the start page first so the login is sent with it.
    client
        .get(format!("http://{}/", hostname))
        .send()
        .await?
        .text()
        .await?;

    login(&client, hostname, username, password).await?;

    let response = client
        .get(format!("http://{}/PortStatisticsRpm.htm", hostname))
        .send()
        .await?
        .text()
        .await?;

    if !response.contains("max_port_num") {
        return Err(anyhow!(
            "Login reported no error, but the statistics page does not contain port data (wrong password, unsupported firmware or session not kept?). Response starts with: {}",
            response_excerpt(&response)
        ));
    }

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::check_logon_response;

    #[test]
    fn logon_success() {
        assert!(check_logon_response("var logonInfo = new Array(
0,
0,0);").is_ok());
    }

    #[test]
    fn logon_wrong_password() {
        let err = check_logon_response("var logonInfo = new Array(1,0,0);").unwrap_err();
        assert!(err.to_string().contains("password"));
    }

    #[test]
    fn logon_unexpected_page() {
        assert!(check_logon_response("<html></html>").is_err());
    }
}

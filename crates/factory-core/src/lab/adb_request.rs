//! The first request an adb client sends the adb server on a connection, in adb's smart-socket
//! protocol: four hex digits of length, then the service. What the lab's adb proxy reads to tell
//! which device a connection is for (#187).

/// What a connection's first request is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// No device: the server's version, its device list, a stream of it, its features.
    Host,
    /// One device, named by its serial.
    Device(String),
    /// A device the server picks, or one named by something other than its serial (a transport
    /// id, `usb:`, `model:`): it can't be told which.
    Any,
    /// Kills the adb server, which every lease shares.
    Kill,
}

/// The length a request's four hex digits give; none when they are not hex.
pub fn length(head: [u8; 4]) -> Option<usize> {
    let digits = std::str::from_utf8(&head).ok()?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    usize::from_str_radix(digits, 16).ok()
}

/// The answer that refuses a request, as the adb server words one: `FAIL`, the length of
/// `why` in four hex digits, then `why`.
pub fn fail(why: &str) -> Vec<u8> {
    let why = &why.as_bytes()[..why.len().min(0xffff)];
    let mut answer = format!("FAIL{:04x}", why.len()).into_bytes();
    answer.extend_from_slice(why);
    answer
}

/// What `service`, a connection's first request, is for.
pub fn target(service: &str) -> Target {
    if let Some(rest) = service.strip_prefix("host-serial:") {
        let Some((serial, command)) = split_serial(rest) else {
            return Target::Host;
        };
        return match command {
            "kill" => Target::Kill,
            _ => by_serial(serial),
        };
    }
    for prefix in ["host-usb:", "host-local:", "host-transport-id:"] {
        if let Some(rest) = service.strip_prefix(prefix) {
            let command = if prefix == "host-transport-id:" {
                rest.split_once(':').map_or("", |(_, c)| c)
            } else {
                rest
            };
            return if command == "kill" {
                Target::Kill
            } else {
                Target::Any
            };
        }
    }
    let Some(command) = service.strip_prefix("host:") else {
        return Target::Host;
    };
    if command == "kill" {
        return Target::Kill;
    }
    if let Some(serial) = command
        .strip_prefix("transport:")
        .or_else(|| command.strip_prefix("tport:serial:"))
    {
        return by_serial(serial);
    }
    if command.starts_with("transport-") || command.starts_with("tport:") {
        return Target::Any;
    }
    Target::Host
}

/// The device `serial` names: by its serial, or any when it is one of the qualifiers adb also
/// takes in its place.
fn by_serial(serial: &str) -> Target {
    if ["usb:", "product:", "model:", "device:"]
        .iter()
        .any(|q| serial.starts_with(q))
    {
        Target::Any
    } else {
        Target::Device(serial.to_owned())
    }
}

/// The serial and the command of `host-serial:`'s rest, as the adb server splits them: a serial
/// may hold colons of its own (`127.0.0.1:5555`, `[::1]:5555`, `usb:1-1`).
fn split_serial(rest: &str) -> Option<(&str, &str)> {
    for qualifier in ["usb:", "product:", "model:", "device:"] {
        if let Some(after) = rest.strip_prefix(qualifier) {
            let end = qualifier.len() + after.find(':')?;
            return Some((&rest[..end], &rest[end + 1..]));
        }
    }
    let mut from = 0;
    for protocol in ["tcp:", "udp:"] {
        if rest.starts_with(protocol) {
            from = protocol.len();
        }
    }
    if rest[from..].starts_with('[')
        && let Some(close) = rest[from..].find(']')
    {
        from += close;
    }
    let colon = from + rest[from..].find(':')?;
    let after = &rest[colon + 1..];
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let end = if digits > 0 && after.as_bytes().get(digits) == Some(&b':') {
        colon + 1 + digits
    } else {
        colon
    };
    Some((&rest[..end], &rest[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str) -> Target {
        Target::Device(serial.to_owned())
    }

    #[test]
    fn a_request_names_the_device_it_is_for() {
        let cases = [
            ("host:transport:FAKEPHONE01", device("FAKEPHONE01")),
            ("host:tport:serial:emulator-5554", device("emulator-5554")),
            ("host:transport:127.0.0.1:5555", device("127.0.0.1:5555")),
            ("host-serial:FAKEPHONE01:get-state", device("FAKEPHONE01")),
            (
                "host-serial:127.0.0.1:5555:forward:tcp:1;tcp:2",
                device("127.0.0.1:5555"),
            ),
            (
                "host-serial:tcp:10.0.0.2:5555:get-state",
                device("tcp:10.0.0.2:5555"),
            ),
            ("host-serial:[::1]:5555:get-serialno", device("[::1]:5555")),
            (
                "host-serial:emulator-5554:forward:tcp:8081;tcp:8081",
                device("emulator-5554"),
            ),
        ];
        for (service, want) in cases {
            assert_eq!(target(service), want, "{service}");
        }
    }

    #[test]
    fn a_request_the_server_picks_a_device_for_is_for_any() {
        for service in [
            "host:transport-any",
            "host:transport-usb",
            "host:transport-local",
            "host:transport-id:3",
            "host:tport:any",
            "host:tport:usb",
            "host:tport:id:3",
            "host:transport:usb:1-1",
            "host:transport:model:Pixel_8",
            "host-serial:usb:1-1:get-state",
            "host-usb:get-state",
            "host-local:forward:tcp:1;tcp:2",
            "host-transport-id:3:get-state",
        ] {
            assert_eq!(target(service), Target::Any, "{service}");
        }
    }

    #[test]
    fn a_request_of_the_server_alone_names_no_device() {
        for service in [
            "host:version",
            "host:devices",
            "host:devices-l",
            "host:track-devices",
            "host:features",
            "host:host-features",
            "shell:ls",
            "host-serial:nocolon",
        ] {
            assert_eq!(target(service), Target::Host, "{service}");
        }
    }

    #[test]
    fn killing_the_server_is_a_kill_however_it_is_addressed() {
        for service in ["host:kill", "host-serial:FAKEPHONE01:kill", "host-usb:kill"] {
            assert_eq!(target(service), Target::Kill, "{service}");
        }
    }

    #[test]
    fn a_length_is_four_hex_digits() {
        assert_eq!(length(*b"001b"), Some(27));
        assert_eq!(length(*b"FFFF"), Some(0xffff));
        assert_eq!(length(*b"OKAY"), None);
        assert_eq!(length(*b"+01b"), None);
    }

    #[test]
    fn a_refusal_is_fail_its_length_and_why() {
        assert_eq!(fail("taken"), b"FAIL0005taken".to_vec());
    }
}

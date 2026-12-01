//! What WaOS's provisioning profile, `embedded.mobileprovision` in its bundle, says of signing
//! code on the device: a development profile, as AltStore, SideStore and Xcode install an app
//! with, lets the app be debugged (`get-task-allow`) and names the developer certificates its team
//! signs with, one of which the user's store can export; a distribution one, as AltStore PAL and
//! the App Store install with, does neither, and nothing it carries could sign.

use plist::Value;

/// The team of `profile`, a provisioning profile's bytes, where it is a development profile;
/// none for a distribution one or bytes that are none.
pub(crate) fn development_team(profile: &[u8]) -> Option<String> {
    let start = find(profile, b"<?xml")?;
    let end = start + find(&profile[start..], b"</plist>")? + b"</plist>".len();
    let list = Value::from_reader_xml(&profile[start..end]).ok()?;
    let list = list.as_dictionary()?;
    let debuggable = (list.get("Entitlements")?.as_dictionary()?)
        .get("get-task-allow")
        .and_then(Value::as_boolean)
        .unwrap_or(false);
    let has_certificates = (list.get("DeveloperCertificates")?.as_array())
        .is_some_and(|certificates| !certificates.is_empty());
    let team = list
        .get("TeamIdentifier")?
        .as_array()?
        .first()?
        .as_string()?;
    (debuggable && has_certificates).then(|| team.to_owned())
}

fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile's property list as the CMS envelope around it carries it, debuggable or not.
    fn profile(debuggable: bool) -> Vec<u8> {
        let list = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
             <key>DeveloperCertificates</key><array><data>AAAA</data></array>\
             <key>Entitlements</key><dict><key>get-task-allow</key><{debuggable}/></dict>\
             <key>TeamIdentifier</key><array><string>K35WX5NA47</string></array>\
             </dict></plist>"
        );
        [
            b"0\x82\x10\x00 envelope ".as_slice(),
            list.as_bytes(),
            b" signature",
        ]
        .concat()
    }

    #[test]
    fn a_development_profile_names_its_team() {
        assert_eq!(
            development_team(&profile(true)).as_deref(),
            Some("K35WX5NA47")
        );
    }

    #[test]
    fn a_distribution_profile_names_none() {
        assert_eq!(development_team(&profile(false)), None);
    }
}

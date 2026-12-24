//! Asks PowerShell about Windows and the cable driver. Read-only.
//!
//! A driver signed through a catalogue has no signature of its own, and
//! Windows' own tools already know how to look that up. `SWD` entries are left
//! out: they are Microsoft's endpoint objects, not the cable's driver.

/// Prints `kind<TAB>field<TAB>field...`, one fact per line.
pub const SCRIPT: &str = r"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$t = [char]9
$os = Get-CimInstance Win32_OperatingSystem
$v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
'windows' + $t + $os.Caption + ' ' + $v.DisplayVersion + ', build ' + $v.CurrentBuildNumber + '.' + $v.UBR
foreach ($c in Get-CimInstance Win32_Processor) { 'cpu' + $t + $c.Name.Trim() }
$match = 'VB-?Audio|VB-?CABLE'
foreach ($d in Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceName -match $match -and $_.DeviceID -notlike 'SWD\*' }) {
  $e = Get-CimInstance Win32_PnPEntity | Where-Object { $_.DeviceID -eq $d.DeviceID }
  'driver' + $t + $d.DeviceName + $t + $d.DriverVersion + $t + $d.Signer + $t + $e.ConfigManagerErrorCode
}
foreach ($s in Get-CimInstance Win32_SystemDriver | Where-Object { $_.DisplayName -match $match -or $_.Name -match $match }) {
  $p = $s.PathName -replace '^\\\?\?\\', '' -replace '^\\SystemRoot', $env:SystemRoot
  $a = Get-AuthenticodeSignature -LiteralPath $p
  'file' + $t + (Split-Path -Leaf $p) + $t + $s.State + $t + $a.Status + $t + $a.SignerCertificate.Subject
}
";

/// PowerShell can put this in front of UTF-8 output.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Facts read from the script's output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub system: Vec<(String, String)>,
    pub drivers: Vec<String>,
}

pub fn parse(output: &str) -> Facts {
    let mut facts = Facts::default();
    for line in output.trim_start_matches(BYTE_ORDER_MARK).lines() {
        let fields: Vec<&str> = line.split('\t').map(known).collect();
        match fields[..] {
            ["windows", text] => facts.system.push(("Windows".into(), text.into())),
            ["cpu", text] => facts.system.push(("Processor".into(), text.into())),
            ["driver", name, version, signer, code] => facts.drivers.push(format!(
                "{name} {version}, signed by {signer}, {}",
                device_state(code)
            )),
            ["file", name, state, status, subject] => facts.drivers.push(format!(
                "{name} is {}, signature {status}, certificate {subject}",
                state.to_lowercase()
            )),
            _ => {}
        }
    }
    facts
}

fn known(field: &str) -> &str {
    match field.trim() {
        "" => "unknown",
        text => text,
    }
}

/// Device Manager's problem code. Windows uses 0 for a working device.
fn device_state(code: &str) -> String {
    match code {
        "0" => "device works".into(),
        "unknown" => "device state unknown".into(),
        other => format!("Device Manager code {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_facts_and_skips_noise() {
        let facts = parse(
            "\u{feff}windows\tWindows 11 Pro 25H2, build 26200.1\r\n\
             warning\r\n\
             cpu\tSome CPU\r\n\
             driver\tVB-Audio Virtual Cable\t1.2\tA Signer\t0\r\n\
             file\tcable.sys\tRunning\tValid\tCN=A, O=B\r\n",
        );
        assert_eq!(facts.system.len(), 2);
        assert_eq!(facts.system[0].1, "Windows 11 Pro 25H2, build 26200.1");
        assert_eq!(
            facts.drivers,
            [
                "VB-Audio Virtual Cable 1.2, signed by A Signer, device works",
                "cable.sys is running, signature Valid, certificate CN=A, O=B",
            ]
        );
    }

    #[test]
    fn does_not_invent_missing_values() {
        let facts = parse("driver\tCable\t\t\t52");
        assert_eq!(
            facts.drivers,
            ["Cable unknown, signed by unknown, Device Manager code 52"]
        );
    }
}

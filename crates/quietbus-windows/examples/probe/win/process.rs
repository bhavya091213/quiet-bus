//! One app: its sessions, its volume, its audio and its CPU use.

#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::time::Duration;

use windows::core::{IUnknown, Interface, Ref, HRESULT, PWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, AudioSessionStateActive, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioClient, IAudioSessionControl2, IAudioSessionManager2, ISimpleAudioVolume,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VT_BLOB;

use super::com::{activate, Context, Endpoint, Handle, Res};
use super::stream::{with_event, Opened};

/// Process loopback has no mix format, so the caller chooses one.
const LOOPBACK_RATE: u32 = 48_000;
const LOOPBACK_CHANNELS: u16 = 2;
/// Lowest session volume that leaves room to turn it down.
const MIN_VOLUME: f32 = 0.05;
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);

/// Reports that Windows has opened the loopback client, or failed to.
struct Activated(mpsc::Sender<()>);

// Like #[implement], which would need a direct dependency on windows-core. The
// object is agile, as process loopback activation requires.
windows::core::implement_decl! {
    impl Activated as Activated_Impl: [IActivateAudioInterfaceCompletionHandler]
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        // The receiver may have given up waiting already.
        let _ = self.0.send(());
        Ok(())
    }
}

/// Opens a copy of everything `pid` and its children play.
pub fn open_loopback(pid: u32) -> Res<Opened> {
    let client = activate_loopback(pid)?;
    let align = LOOPBACK_CHANNELS * 4;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: LOOPBACK_CHANNELS,
        nSamplesPerSec: LOOPBACK_RATE,
        nAvgBytesPerSec: LOOPBACK_RATE * u32::from(align),
        nBlockAlign: align,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: the format is valid during the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            0,
            0,
            &raw const format,
            None,
        )
    }
    .context("starting process loopback")?;
    with_event(client, LOOPBACK_RATE, LOOPBACK_CHANNELS, 0)
}

fn activate_loopback(pid: u32) -> Res<IAudioClient> {
    let mut target = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    });
    // Never cleared: that would free `target` with the wrong allocator.
    let parameters = Box::new(ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut *target).cast(),
                    },
                },
            }),
        },
    }));
    let (sender, receiver) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(sender).into();
    // SAFETY: `target` and `parameters` stay allocated until Windows has
    // answered. If it never does, they are leaked below.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const **parameters),
            &handler,
        )
    }
    .context("asking for process loopback, which needs Windows build 20348 or later")?;
    if receiver.recv_timeout(ACTIVATION_TIMEOUT).is_err() {
        // Windows may still read them.
        std::mem::forget((target, parameters));
        return Err("Windows did not answer the process loopback request".into());
    }
    let mut status = HRESULT(0);
    let mut client: Option<IUnknown> = None;
    // SAFETY: both outputs are valid; the operation has completed.
    unsafe { operation.GetActivateResult(&raw mut status, &raw mut client) }
        .context("reading the process loopback result")?;
    status.ok().context("opening process loopback")?;
    client
        .ok_or("process loopback returned nothing")?
        .cast()
        .context("opening process loopback")
}

/// One audio session of an app on one output device.
pub struct Session {
    pub pid: u32,
    pub app: String,
    pub endpoint: Endpoint,
    pub is_active: bool,
    volume: ISimpleAudioVolume,
}

/// Lists sessions on every output, without the system sounds. An output that
/// cannot be read is named and skipped, so it does not stop the test of another.
pub fn sessions(endpoints: &[Endpoint]) -> Vec<Session> {
    endpoints
        .iter()
        .filter(|endpoint| endpoint.plays)
        .flat_map(|endpoint| {
            sessions_on(endpoint).unwrap_or_else(|why| {
                eprintln!("Skipping {}: {why}", endpoint.name);
                Vec::new()
            })
        })
        .collect()
}

fn sessions_on(endpoint: &Endpoint) -> Res<Vec<Session>> {
    let mut found = Vec::new();
    let manager: IAudioSessionManager2 = activate(&endpoint.id)?;
    // SAFETY: plain COM calls on live objects.
    let list = unsafe { manager.GetSessionEnumerator() }.context("listing apps")?;
    // SAFETY: as above.
    let count = unsafe { list.GetCount() }.context("counting apps")?;
    for index in 0..count {
        // SAFETY: the index is below the count of this fixed list.
        let session = unsafe {
            let control = list.GetSession(index).context("reading an app")?;
            let control: IAudioSessionControl2 = control.cast().context("reading an app")?;
            Session {
                pid: control.GetProcessId().context("reading an app's process")?,
                is_active: control.GetState() == Ok(AudioSessionStateActive),
                volume: control.cast().context("reading an app's volume")?,
                app: String::new(),
                endpoint: endpoint.clone(),
            }
        };
        if session.pid != 0 {
            let app = process_name(session.pid).unwrap_or_else(|_| "unknown".into());
            found.push(Session { app, ..session });
        }
    }
    Ok(found)
}

fn open_process(pid: u32) -> Res<Handle> {
    // SAFETY: plain call; the returned handle is ours and closes on drop.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map(Handle)
        .context(&format!("opening process {pid}"))
}

/// The file name of a process, without its folder.
fn process_name(pid: u32) -> Res<String> {
    let process = open_process(pid)?;
    let mut path = vec![0_u16; 32_768];
    let mut length = path.len() as u32;
    // SAFETY: `length` holds the size of the buffer, which outlives the call.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &raw mut length,
        )
    }
    .context("reading a process name")?;
    let path = String::from_utf16_lossy(&path[..length as usize]);
    Ok(path.rsplit('\\').next().unwrap_or_default().to_string())
}

/// Seconds of processor time a process has used so far.
pub fn cpu_seconds(pid: u32) -> Res<f64> {
    let process = open_process(pid)?;
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the handle is open and all four outputs are valid.
    unsafe {
        GetProcessTimes(
            process.0,
            &raw mut created,
            &raw mut ended,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .context("reading processor time")?;
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    if ticks(ended) != 0 {
        return Err(format!("process {pid} has ended"));
    }
    Ok((ticks(kernel) + ticks(user)) as f64 / 1e7)
}

/// Remembers volumes and puts them back when dropped.
pub struct VolumeGuard(Vec<(ISimpleAudioVolume, f32, bool)>);

impl VolumeGuard {
    pub fn remember<'a>(sessions: impl Iterator<Item = &'a Session>) -> Res<Self> {
        let mut saved = Vec::new();
        for session in sessions {
            // SAFETY: plain COM calls on a live object.
            let (level, muted) = unsafe {
                (
                    session
                        .volume
                        .GetMasterVolume()
                        .context("reading a volume")?,
                    session
                        .volume
                        .GetMute()
                        .context("reading a mute")?
                        .as_bool(),
                )
            };
            eprintln!(
                "{} on {} was at {:.0}%, {}.",
                session.app,
                session.endpoint.name,
                level * 100.0,
                if muted { "muted" } else { "not muted" }
            );
            saved.push((session.volume.clone(), level, muted));
        }
        Ok(Self(saved))
    }

    /// False when a session is muted or too quiet to compare levels.
    pub fn is_audible(&self) -> bool {
        self.0
            .iter()
            .all(|(_, level, muted)| !muted && *level >= MIN_VOLUME)
    }

    /// Sets every volume to a share of what it was. A share of at most 1 can
    /// never make the app louder than the user had it.
    pub fn set(&self, share: f32, muted: bool) -> Res<()> {
        self.0
            .iter()
            .try_for_each(|(volume, level, _)| {
                write_volume(volume, level * share.clamp(0.0, 1.0), muted)
            })
            .context("changing the volume")
    }
}

impl Drop for VolumeGuard {
    fn drop(&mut self) {
        let failed = self
            .0
            .iter()
            .filter(|(volume, level, muted)| write_volume(volume, *level, *muted).is_err())
            .count();
        if failed == 0 {
            eprintln!("The volume is back as it was.");
        } else {
            eprintln!("{failed} volume(s) could not be restored. Set them in the volume mixer.");
        }
    }
}

fn write_volume(volume: &ISimpleAudioVolume, level: f32, muted: bool) -> windows::core::Result<()> {
    // SAFETY: plain COM calls; a null event context is allowed.
    unsafe {
        let level = volume.SetMasterVolume(level, std::ptr::null());
        // Try the mute even when the level failed, so a restore does all it can.
        volume.SetMute(muted, std::ptr::null()).and(level)
    }
}

/// Makes Ctrl+C end the loops instead of the process.
pub fn catch_ctrl_c() -> Res<()> {
    // Only this one function is needed from the crate's console feature.
    windows::core::link!("kernel32.dll" "system" fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> windows::core::BOOL>,
        add: windows::core::BOOL
    ) -> windows::core::BOOL);
    // SAFETY: the handler is a static function that only stores to an atomic
    // and sleeps.
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), true.into()) }
        .ok()
        .context("catching Ctrl+C")
}

unsafe extern "system" fn on_ctrl(event: u32) -> windows::core::BOOL {
    const CTRL_BREAK_EVENT: u32 = 1;
    super::stream::CANCELLED.store(true, std::sync::atomic::Ordering::Relaxed);
    if event > CTRL_BREAK_EVENT {
        // The window is closing: Windows ends the process when this returns.
        std::thread::sleep(Duration::from_secs(3));
    }
    true.into()
}

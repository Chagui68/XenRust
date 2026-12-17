//! WinUSB access to one USB device: Microsoft's generic user-mode USB driver, which works with
//! Memory integrity (HVCI) on, unlike the Kinect SDK's kinectcamera.sys. The device must use the
//! WinUSB driver (Zadig: see docs/KINECT_USB.md). All `unsafe` of the native Kinect is here.

use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_SUCCESS,
};
use windows_sys::Win32::Devices::Usb::{
    GUID_DEVINTERFACE_USB_DEVICE, USB_DEVICE_DESCRIPTOR, USBD_ISO_PACKET_DESCRIPTOR,
    WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION_EX, WINUSB_SETUP_PACKET, WinUsb_AbortPipe,
    WinUsb_ControlTransfer, WinUsb_Free, WinUsb_GetDescriptor, WinUsb_GetOverlappedResult,
    WinUsb_Initialize, WinUsb_QueryPipeEx, WinUsb_ReadIsochPipeAsap, WinUsb_ReadPipe,
    WinUsb_RegisterIsochBuffer, WinUsb_UnregisterIsochBuffer, WinUsb_WritePipe,
};
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Threading::CreateEventW;

const USB_DEVICE_DESCRIPTOR_TYPE: u8 = 1;

/// Device interface paths of present USB devices whose path names `vid`/`pid`.
fn device_paths(vid: u16, pid: u16) -> io::Result<Vec<Vec<u16>>> {
    let want = format!("vid_{vid:04x}&pid_{pid:04x}");
    let mut len = 0u32;
    // SAFETY: plain out-parameter and a buffer of the size cfgmgr32 asked for.
    let list = unsafe {
        if CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &GUID_DEVINTERFACE_USB_DEVICE,
            std::ptr::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        ) != CR_SUCCESS
        {
            return Err(io::Error::other("CM_Get_Device_Interface_List_Size failed"));
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_USB_DEVICE,
            std::ptr::null(),
            buf.as_mut_ptr(),
            len,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        ) != CR_SUCCESS
        {
            return Err(io::Error::other("CM_Get_Device_Interface_List failed"));
        }
        buf
    };
    Ok(list
        .split(|&c| c == 0)
        .filter(|p| String::from_utf16_lossy(p).to_lowercase().contains(&want))
        .map(|p| p.iter().copied().chain([0]).collect())
        .collect())
}

/// Returns whether at least one USB device interface matching `vid`:`pid` is currently present.
/// Does not open an exclusive WinUSB handle, so it is safe to call from the launcher UI.
pub fn is_device_present(vid: u16, pid: u16) -> bool {
    device_paths(vid, pid).is_ok_and(|paths| !paths.is_empty())
}

/// An open USB device (first interface) through WinUSB.
pub struct Device {
    file: HANDLE,
    iface: WINUSB_INTERFACE_HANDLE,
}

// WinUSB handles may be used from any thread; WinUSB serializes per pipe.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    /// Opens the first present device `vid`:`pid`. Fails when it does not use the WinUSB driver.
    pub fn open(vid: u16, pid: u16) -> io::Result<Device> {
        let paths = device_paths(vid, pid)?;
        let Some(path) = paths.first() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "USB device {vid:04X}:{pid:04X} not connected, or its driver failed to start"
                ),
            ));
        };
        // SAFETY: path is NUL-terminated; the handles are closed in Drop or on failure here.
        unsafe {
            let file = CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            );
            if file as isize == -1 {
                let e = io::Error::last_os_error();
                // WinUSB devices open for one program at a time.
                if e.kind() == io::ErrorKind::PermissionDenied {
                    return Err(io::Error::new(
                        e.kind(),
                        format!("{vid:04X}:{pid:04X} is in use by another program ({e})"),
                    ));
                }
                return Err(e);
            }
            let mut iface: WINUSB_INTERFACE_HANDLE = std::ptr::null_mut();
            if WinUsb_Initialize(file, &mut iface) == 0 {
                let e = io::Error::last_os_error();
                CloseHandle(file);
                return Err(io::Error::new(
                    e.kind(),
                    format!("{vid:04X}:{pid:04X} is not on the WinUSB driver ({e})"),
                ));
            }
            Ok(Device { file, iface })
        }
    }

    /// The device descriptor's bcdDevice (hardware revision).
    pub fn bcd_device(&self) -> io::Result<u16> {
        // SAFETY: USB_DEVICE_DESCRIPTOR is plain data the call fills.
        unsafe {
            let mut d: USB_DEVICE_DESCRIPTOR = std::mem::zeroed();
            let mut got = 0u32;
            if WinUsb_GetDescriptor(
                self.iface,
                USB_DEVICE_DESCRIPTOR_TYPE,
                0,
                0,
                (&raw mut d).cast(),
                size_of::<USB_DEVICE_DESCRIPTOR>() as u32,
                &mut got,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(d.bcdDevice)
        }
    }

    /// One control transfer; `data` is sent (OUT, request_type bit 7 clear) or filled (IN).
    /// Returns the bytes moved.
    pub fn control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> io::Result<usize> {
        let setup = WINUSB_SETUP_PACKET {
            RequestType: request_type,
            Request: request,
            Value: value,
            Index: index,
            Length: data.len() as u16,
        };
        let mut done = 0u32;
        // SAFETY: data outlives the synchronous call (null OVERLAPPED waits for completion).
        let ok = unsafe {
            WinUsb_ControlTransfer(
                self.iface,
                setup,
                data.as_mut_ptr(),
                data.len() as u32,
                &mut done,
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(done as usize)
    }

    /// One bulk transfer to (`endpoint` bit 7 clear) or from the device. Returns bytes moved.
    pub fn bulk(&self, endpoint: u8, data: &mut [u8]) -> io::Result<usize> {
        let mut done = 0u32;
        // SAFETY: data outlives the synchronous call.
        let ok = unsafe {
            if endpoint & 0x80 == 0 {
                WinUsb_WritePipe(
                    self.iface,
                    endpoint,
                    data.as_ptr(),
                    data.len() as u32,
                    &mut done,
                    std::ptr::null(),
                )
            } else {
                WinUsb_ReadPipe(
                    self.iface,
                    endpoint,
                    data.as_mut_ptr(),
                    data.len() as u32,
                    &mut done,
                    std::ptr::null(),
                )
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(done as usize)
    }

    /// Bytes the isochronous `endpoint` moves per (micro)frame, from the default setting.
    fn iso_bytes_per_interval(&self, endpoint: u8) -> io::Result<u32> {
        for i in 0..16 {
            // SAFETY: plain out-parameter.
            let mut p: WINUSB_PIPE_INFORMATION_EX = unsafe { std::mem::zeroed() };
            if unsafe { WinUsb_QueryPipeEx(self.iface, 0, i, &mut p) } == 0 {
                break;
            }
            if p.PipeId == endpoint {
                return Ok(p.MaximumBytesPerInterval);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no isochronous endpoint {endpoint:#04x}"),
        ))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: both handles were opened in Device::open.
        unsafe {
            WinUsb_Free(self.iface);
            CloseHandle(self.file);
        }
    }
}

/// An isochronous IN endpoint read continuously on its own thread; each packet's bytes go to
/// the callback. Dropping it stops the stream.
pub struct IsoStream {
    stop: Arc<AtomicBool>,
    dev: Arc<Device>,
    endpoint: u8,
    thread: Option<JoinHandle<()>>,
}

/// Transfers kept queued, and packets per transfer (a multiple of 8: one per microframe of a
/// high-speed millisecond). libfreenect's Windows values.
const XFERS: usize = 8;
const PKTS: usize = 32;

impl IsoStream {
    pub fn start(
        dev: Arc<Device>,
        endpoint: u8,
        mut on_packet: impl FnMut(&[u8]) + Send + 'static,
    ) -> io::Result<IsoStream> {
        let pkt = dev.iso_bytes_per_interval(endpoint)? as usize;
        if pkt == 0 {
            return Err(io::Error::other(format!(
                "endpoint {endpoint:#04x} has no isochronous bandwidth"
            )));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, dev2) = (Arc::clone(&stop), Arc::clone(&dev));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(format!("kinect-iso-{endpoint:02x}"))
            .spawn(move || {
                if let Err(e) = iso_loop(&dev2, endpoint, pkt, &stop2, &mut on_packet, &ready_tx) {
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        ready_rx
            .recv()
            .map_err(|_| io::Error::other("isochronous thread ended"))??;
        Ok(IsoStream {
            stop,
            dev,
            endpoint,
            thread: Some(thread),
        })
    }
}

impl Drop for IsoStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // SAFETY: aborting a pipe only completes its pending reads with an error.
        unsafe { WinUsb_AbortPipe(self.dev.iface, self.endpoint) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn iso_loop(
    dev: &Device,
    endpoint: u8,
    pkt: usize,
    stop: &AtomicBool,
    on_packet: &mut dyn FnMut(&[u8]),
    ready: &std::sync::mpsc::Sender<io::Result<()>>,
) -> io::Result<()> {
    let xfer_len = PKTS * pkt;
    let mut buf = vec![0u8; XFERS * xfer_len];
    let mut descs = vec![
        USBD_ISO_PACKET_DESCRIPTOR {
            Offset: 0,
            Length: 0,
            Status: 0
        };
        XFERS * PKTS
    ];
    // SAFETY: buf, descs and the OVERLAPPEDs live until the buffer is unregistered below, after
    // every queued read completed or the pipe was aborted and they were drained.
    unsafe {
        let mut handle: *mut c_void = std::ptr::null_mut();
        if WinUsb_RegisterIsochBuffer(
            dev.iface,
            endpoint,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut handle,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut ovs: Vec<OVERLAPPED> = (0..XFERS)
            .map(|_| {
                let mut o: OVERLAPPED = std::mem::zeroed();
                o.hEvent = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
                o
            })
            .collect();
        let submit = |i: usize,
                      cont: bool,
                      ovs: &mut [OVERLAPPED],
                      descs: &mut [USBD_ISO_PACKET_DESCRIPTOR]| {
            let ok = WinUsb_ReadIsochPipeAsap(
                handle,
                (i * xfer_len) as u32,
                xfer_len as u32,
                i32::from(cont),
                PKTS as u32,
                descs[i * PKTS..].as_mut_ptr(),
                &ovs[i],
            );
            // ERROR_IO_PENDING is the normal answer.
            ok != 0 || io::Error::last_os_error().raw_os_error() == Some(997)
        };
        let mut queued = 0;
        for i in 0..XFERS {
            if !submit(i, i > 0, &mut ovs, &mut descs) {
                break;
            }
            queued += 1;
        }
        let result = if queued == 0 {
            Err(io::Error::last_os_error())
        } else {
            let _ = ready.send(Ok(()));
            let mut i = 0;
            while queued > 0 {
                let mut got = 0u32;
                let ok = WinUsb_GetOverlappedResult(dev.iface, &ovs[i], &mut got, 1) != 0;
                queued -= 1;
                if ok && !stop.load(Ordering::Acquire) {
                    for d in &descs[i * PKTS..(i + 1) * PKTS] {
                        if d.Status == 0 && d.Length > 0 {
                            let at = i * xfer_len + d.Offset as usize;
                            on_packet(&buf[at..at + (d.Length as usize).min(pkt)]);
                        }
                    }
                }
                // A failed read (missed bus frames) restarts the stream instead of continuing it.
                if !stop.load(Ordering::Acquire) && submit(i, ok, &mut ovs, &mut descs) {
                    queued += 1;
                }
                i = (i + 1) % XFERS;
            }
            Ok(())
        };
        WinUsb_UnregisterIsochBuffer(handle);
        for o in &ovs {
            CloseHandle(o.hEvent);
        }
        result
    }
}

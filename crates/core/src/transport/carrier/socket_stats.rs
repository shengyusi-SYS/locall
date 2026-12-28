//! Read kernel counters only when a caller asks for port details.
use crate::TcpSocketStats;
use socket2::Socket;

#[cfg(windows)]
pub(super) fn read(socket: &Socket) -> Option<TcpSocketStats> {
    use std::{os::windows::io::AsRawSocket, ptr};
    use windows_sys::Win32::Networking::WinSock::{SIO_TCP_INFO, TCP_INFO_v0, WSAIoctl};

    let version = 0u32;
    let mut info = TCP_INFO_v0::default();
    let mut len = 0;
    // SAFETY: synchronous Winsock call with a live socket and matching v0 buffers.
    let status = unsafe {
        WSAIoctl(
            socket.as_raw_socket() as _,
            SIO_TCP_INFO,
            ptr::from_ref(&version).cast(),
            size_of_val(&version) as u32,
            ptr::from_mut(&mut info).cast(),
            size_of_val(&info) as u32,
            &mut len,
            ptr::null_mut(),
            None,
        )
    };
    (status == 0 && len as usize >= size_of_val(&info)).then_some(TcpSocketStats {
        rtt_ms: info.RttUs as f64 / 1000.,
        congestion_window_bytes: info.Cwnd.into(),
        in_flight_bytes: Some(info.BytesInFlight.into()),
        retransmitted_bytes: Some(info.BytesRetrans.into()),
        unsent_bytes: None,
    })
}

#[cfg(target_vendor = "apple")]
use libc::tcp_connection_info as Info;
#[cfg(any(target_os = "linux", target_os = "android"))]
use linux_raw_sys::net::tcp_info as Info;

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn query(socket: &Socket, option: libc::c_int, info: &mut Info) -> Option<usize> {
    use std::{os::fd::AsRawFd, ptr};
    let mut len = size_of_val(info) as libc::socklen_t;
    // SAFETY: the kernel writes at most len bytes. Callers use the matching
    // integer-only platform structure and check which fields were returned.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            option,
            ptr::from_mut(info).cast(),
            &mut len,
        )
    };
    (result == 0).then_some(len as usize)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn read(socket: &Socket) -> Option<TcpSocketStats> {
    use linux_raw_sys::net::tcp_info;
    use std::mem::offset_of;
    // SAFETY: the Linux UAPI tcp_info contains only integers and bit fields.
    let mut info: tcp_info = unsafe { std::mem::zeroed() };
    let len = query(socket, libc::TCP_INFO, &mut info)?;
    if len < offset_of!(tcp_info, tcpi_snd_cwnd) + size_of::<u32>() {
        return None;
    }
    let mss = u64::from(info.tcpi_snd_mss);
    let in_flight = info
        .tcpi_unacked
        .saturating_sub(info.tcpi_sacked + info.tcpi_lost)
        + info.tcpi_retrans;
    Some(TcpSocketStats {
        rtt_ms: f64::from(info.tcpi_rtt) / 1000.,
        congestion_window_bytes: u64::from(info.tcpi_snd_cwnd) * mss,
        in_flight_bytes: Some(u64::from(in_flight) * mss),
        retransmitted_bytes: (len >= offset_of!(tcp_info, tcpi_bytes_retrans) + size_of::<u64>())
            .then_some(info.tcpi_bytes_retrans),
        unsent_bytes: (len >= offset_of!(tcp_info, tcpi_notsent_bytes) + size_of::<u32>())
            .then_some(info.tcpi_notsent_bytes.into()),
    })
}

#[cfg(target_vendor = "apple")]
pub(super) fn read(socket: &Socket) -> Option<TcpSocketStats> {
    use libc::tcp_connection_info;
    // SAFETY: Darwin's tcp_connection_info contains integers and padding.
    let mut info: tcp_connection_info = unsafe { std::mem::zeroed() };
    let len = query(socket, libc::TCP_CONNECTION_INFO, &mut info)?;
    (len >= std::mem::offset_of!(tcp_connection_info, tcpi_txretransmitbytes) + size_of::<u64>())
        .then_some(TcpSocketStats {
            rtt_ms: info.tcpi_srtt.into(),
            congestion_window_bytes: info.tcpi_snd_cwnd.into(),
            in_flight_bytes: None,
            retransmitted_bytes: Some(info.tcpi_txretransmitbytes),
            unsent_bytes: None,
        })
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
)))]
pub(super) fn read(_: &Socket) -> Option<TcpSocketStats> {
    None
}

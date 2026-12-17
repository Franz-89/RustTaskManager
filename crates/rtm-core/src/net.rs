//! A minimal blocking HTTPS GET over WinHTTP (system proxy settings, TLS by the OS).
//!
//! Shared by the VirusTotal lookup and the update check. Callers run it on a worker thread.

use std::{
    io,
    ptr::{null, null_mut},
};

use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};

struct Internet(*mut std::ffi::c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful WinHttp open call.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn open(handle: *mut std::ffi::c_void) -> io::Result<Internet> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Internet(handle))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Builds the request header block; header names and values must not contain line breaks.
fn header_block(headers: &[(&str, &str)]) -> io::Result<String> {
    let mut block = String::new();
    for (name, value) in headers {
        if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid header",
            ));
        }
        block.push_str(name);
        block.push_str(": ");
        block.push_str(value);
        block.push_str("\r\n");
    }
    Ok(block)
}

/// Returns the HTTP status and the body of `GET https://host/path` (port 443), with the given
/// `User-Agent` and extra headers. Fails when the body exceeds `max_body` bytes.
pub fn http_get(
    host: &str,
    path: &str,
    user_agent: &str,
    headers: &[(&str, &str)],
    max_body: usize,
) -> io::Result<(u16, Vec<u8>)> {
    get(host, path, user_agent, headers, max_body, true)
}

/// [`http_get`] for requests that carry credentials: redirects are never followed (WinHTTP
/// would resend custom headers to the new host) and a 3xx answer is an error.
pub fn http_get_no_redirect(
    host: &str,
    path: &str,
    user_agent: &str,
    headers: &[(&str, &str)],
    max_body: usize,
) -> io::Result<(u16, Vec<u8>)> {
    get(host, path, user_agent, headers, max_body, false)
}

/// Whether a status is a redirect (the 3xx class).
fn is_redirect(status: u16) -> bool {
    (300..400).contains(&status)
}

fn get(
    host: &str,
    path: &str,
    user_agent: &str,
    headers: &[(&str, &str)],
    max_body: usize,
    follow_redirects: bool,
) -> io::Result<(u16, Vec<u8>)> {
    let headers = wide(&header_block(headers)?);
    if user_agent.contains(['\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid user agent",
        ));
    }
    // SAFETY: all strings are NUL-terminated wide strings that live for the call.
    let session = open(unsafe {
        WinHttpOpen(
            wide(user_agent).as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    })?;
    // SAFETY: the session handle is live.
    ok(unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 20_000) })?;
    let host_w = wide(host);
    // SAFETY: the session handle and host string are valid.
    let connection = open(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), 443, 0) })?;
    let path_w = wide(path);
    // SAFETY: valid handles and NUL-terminated strings; the accept-type list is null.
    let request = open(unsafe {
        WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        )
    })?;
    if !follow_redirects {
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        // SAFETY: the request handle is live and the buffer is a u32 of the stated size.
        ok(unsafe {
            WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&policy as *const u32).cast(),
                size_of::<u32>() as u32,
            )
        })?;
    }
    // SAFETY: the headers are a wide string of the stated length (-1 = NUL-terminated).
    ok(unsafe { WinHttpSendRequest(request.0, headers.as_ptr(), u32::MAX, null(), 0, 0, 0) })?;
    // SAFETY: the request was sent.
    ok(unsafe { WinHttpReceiveResponse(request.0, null_mut()) })?;

    let mut status = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the output is a writable u32 and `size` states its length.
    ok(unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        )
    })?;

    if !follow_redirects && is_redirect(status as u16) {
        return Err(io::Error::other("the server answered with a redirect"));
    }
    let mut body = Vec::new();
    loop {
        let mut available = 0_u32;
        // SAFETY: the output is a writable u32.
        ok(unsafe { WinHttpQueryDataAvailable(request.0, &mut available) })?;
        if available == 0 {
            break;
        }
        if body.len() + available as usize > max_body {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "answer too large",
            ));
        }
        let start = body.len();
        body.resize(start + available as usize, 0);
        let mut read = 0_u32;
        // SAFETY: the buffer holds `available` writable bytes past `start`.
        ok(unsafe {
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast(),
                available,
                &mut read,
            )
        })?;
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }
    Ok((status as u16, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_3xx_class_is_a_redirect() {
        assert!(is_redirect(301) && is_redirect(302) && is_redirect(307) && is_redirect(399));
        assert!(!is_redirect(200) && !is_redirect(299) && !is_redirect(400) && !is_redirect(0));
    }

    #[test]
    fn header_block_joins_lines_and_rejects_injection() {
        assert_eq!(
            header_block(&[("accept", "application/json"), ("x-a", "b")]).unwrap(),
            "accept: application/json\r\nx-a: b\r\n"
        );
        assert!(header_block(&[("x", "a\r\nevil: 1")]).is_err());
        assert!(header_block(&[("x:y", "a")]).is_err());
    }
}

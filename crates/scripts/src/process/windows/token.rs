// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io,
    mem::{size_of, size_of_val},
    ptr::null_mut,
};

use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{
        EqualSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
        PSID, SECURITY_MAX_SID_SIZE, TOKEN_APPCONTAINER_INFORMATION, TOKEN_GROUPS,
        TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenAppContainerSid,
        TokenCapabilities, TokenIntegrityLevel, TokenIsAppContainer,
        TokenIsLessPrivilegedAppContainer, TokenSandBoxInert, TokenUIAccess,
    },
    System::{
        SystemServices::{PROCESS_MITIGATION_CHILD_PROCESS_POLICY, SECURITY_MANDATORY_LOW_RID},
        Threading::{GetProcessMitigationPolicy, OpenProcessToken, ProcessChildProcessPolicy},
    },
};

use super::{checked, owned, unavailable};

pub(super) fn verify(process: HANDLE, expected_sid: Option<PSID>) -> io::Result<()> {
    let mut token = null_mut();
    // SAFETY: the caller owns or borrows this live process handle, and token is writable.
    checked(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) })?;
    let token = unsafe { owned(token) }?;
    use std::os::windows::io::AsRawHandle;
    let token = token.as_raw_handle();
    if number(token, TokenIsAppContainer)? == 0
        || number(token, TokenIsLessPrivilegedAppContainer)? == 0
        || number(token, TokenSandBoxInert)? != 0
        || number(token, TokenUIAccess)? != 0
    {
        return Err(unavailable("worker requires a restricted LPAC token"));
    }

    let mut capabilities = TOKEN_GROUPS::default();
    let mut identity = WithSid::<TOKEN_APPCONTAINER_INFORMATION>::default();
    let mut integrity = WithSid::<TOKEN_MANDATORY_LABEL>::default();
    // SAFETY: these are the documented result types with space for any appended SID.
    unsafe {
        query(
            token,
            TokenCapabilities,
            &mut capabilities,
            size_of::<u32>(),
        )?;
        query(
            token,
            TokenAppContainerSid,
            &mut identity,
            size_of::<TOKEN_APPCONTAINER_INFORMATION>(),
        )?;
        query(
            token,
            TokenIntegrityLevel,
            &mut integrity,
            size_of::<TOKEN_MANDATORY_LABEL>(),
        )?;
    }
    if capabilities.GroupCount != 0 {
        return Err(unavailable("worker token has AppContainer capabilities"));
    }

    let sid = identity.info.TokenAppContainer;
    let label = integrity.info.Label.Sid;
    // SAFETY: these pointers were filled by GetTokenInformation, and the buffers remain live.
    unsafe {
        if sid.is_null()
            || IsValidSid(sid) == 0
            || expected_sid.is_some_and(|expected| EqualSid(sid, expected) == 0)
        {
            return Err(unavailable(
                "worker has an unexpected AppContainer identity",
            ));
        }
        if label.is_null() || IsValidSid(label) == 0 {
            return Err(unavailable("worker integrity SID is invalid"));
        }
        let count = *GetSidSubAuthorityCount(label);
        if count != 1 || *GetSidSubAuthority(label, 0) > SECURITY_MANDATORY_LOW_RID as u32 {
            return Err(unavailable("worker token is above low integrity"));
        }
    }

    let mut policy = PROCESS_MITIGATION_CHILD_PROCESS_POLICY::default();
    // SAFETY: the policy buffer has the documented size and the process remains live.
    checked(unsafe {
        GetProcessMitigationPolicy(
            process,
            ProcessChildProcessPolicy,
            (&raw mut policy).cast(),
            size_of_val(&policy),
        )
    })?;
    // SAFETY: Flags is the documented raw union view. The first bit denies child creation.
    if unsafe { policy.Anonymous.Flags } & 1 == 0 {
        return Err(unavailable("worker can create child processes"));
    }
    Ok(())
}

#[repr(C)]
struct WithSid<T> {
    info: T,
    sid: [u8; SECURITY_MAX_SID_SIZE as usize],
}

impl<T: Default> Default for WithSid<T> {
    fn default() -> Self {
        Self {
            info: T::default(),
            sid: [0; SECURITY_MAX_SID_SIZE as usize],
        }
    }
}

fn number(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
    let mut value = 0;
    // SAFETY: each caller selects a GetTokenInformation class that returns a DWORD.
    unsafe { query(token, class, &mut value, size_of::<u32>()) }?;
    Ok(value)
}

unsafe fn query<T>(
    token: HANDLE,
    class: TOKEN_INFORMATION_CLASS,
    output: &mut T,
    minimum: usize,
) -> io::Result<()> {
    let mut received = 0;
    checked(unsafe {
        GetTokenInformation(
            token,
            class,
            (output as *mut T).cast(),
            size_of::<T>() as u32,
            &mut received,
        )
    })
    .map_err(|error| unavailable(format!("worker token query failed: {error}")))?;
    if (received as usize) < minimum {
        return Err(unavailable("incomplete worker token information"));
    }
    Ok(())
}

' Thin wrappers around roRegistrySection for the "MediaKraken" namespace.
function MK_RegistryRead(key as string, default as string) as string
    section = CreateObject("roRegistrySection", "MediaKraken")
    if section = invalid then return default
    if not section.Exists(key) then return default
    value = section.Read(key)
    if value = invalid or value = "" then return default
    return value
end function

function MK_RegistryWrite(key as string, value as string) as boolean
    section = CreateObject("roRegistrySection", "MediaKraken")
    if section = invalid then return false
    ok = section.Write(key, value)
    section.Flush()
    return ok
end function

function MK_DefaultServerUrl() as string
    ' Override at sideload time by writing the "ServerUrl" registry key, or
    ' edit this fallback for a fixed deployment.
    return "https://mk.mediakraken.media"
end function

function MK_GetServerUrl() as string
    return MK_RegistryRead("ServerUrl", MK_DefaultServerUrl())
end function

' The server base URL without a trailing slash, for the Origin header the
' same-origin middleware compares against MKWEBAPP_ALLOWED_ORIGINS.
function MK_GetServerOrigin() as string
    url = MK_GetServerUrl()
    while url.Len() > 0 and url.Right(1) = "/"
        url = url.Left(url.Len() - 1)
    end while
    return url
end function

' Session cookie persistence. The value is the full "name=value" pair taken
' from the Set-Cookie header of POST /api/login, echoed back verbatim as the
' Cookie header on authenticated requests. Empty string means "not logged in".
function MK_GetSessionCookie() as string
    return MK_RegistryRead("SessionCookie", "")
end function

function MK_SaveSessionCookie(cookie as string) as boolean
    if cookie = "" then return MK_ClearSessionCookie()
    return MK_RegistryWrite("SessionCookie", cookie)
end function

function MK_ClearSessionCookie() as boolean
    section = CreateObject("roRegistrySection", "MediaKraken")
    if section = invalid then return false
    if not section.Exists("SessionCookie") then return true
    section.Delete("SessionCookie")
    section.Flush()
    return true
end function

' Remembered sign-in for one-tap startup and silent session-expiry
' reconnects. The credentials live in the channel's private registry —
' the same trust model as the session cookie (per-channel sandbox, not
' readable by other channels or apps) — and the server URL is stored with
' them so they are only ever offered to the server they were entered for
' (a server change simply stops matching until the user re-remembers).
function MK_GetRememberedLogin() as object
    url = MK_RegistryRead("RememberUrl", "")
    user = MK_RegistryRead("RememberUser", "")
    pass = MK_RegistryRead("RememberPass", "")
    if url = "" or user = "" or pass = "" then return invalid
    return { url: url, user: user, pass: pass }
end function

function MK_SaveRememberedLogin(url as string, user as string, pass as string) as boolean
    ok = MK_RegistryWrite("RememberUrl", url)
    ok = MK_RegistryWrite("RememberUser", user) and ok
    ok = MK_RegistryWrite("RememberPass", pass) and ok
    return ok
end function

function MK_ClearRememberedLogin() as boolean
    section = CreateObject("roRegistrySection", "MediaKraken")
    if section = invalid then return false
    for each key in ["RememberUrl", "RememberUser", "RememberPass"]
        if section.Exists(key) then section.Delete(key)
    end for
    section.Flush()
    return true
end function

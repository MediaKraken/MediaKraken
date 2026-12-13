' Shared HTTP helpers for the task components. Each task XML includes this
' file with a <script> tag: BrightScript component scripts live in their own
' scope, so a helper defined in one task is invisible to the others.

' The server base URL without a trailing slash, suitable as an Origin header
' value: the server's same-origin middleware compares it (exactly, or as a
' path prefix) against MKWEBAPP_ALLOWED_ORIGINS.
function MK_ServerOrigin(serverUrl as string) as string
    url = serverUrl
    while url.Len() > 0 and url.Right(1) = "/"
        url = url.Left(url.Len() - 1)
    end while
    return url
end function

' The "error" string of a JSON error body, or "" when it is absent or the
' body does not parse. Used to show the server's own message on 4xx/5xx.
function MK_JsonErrorText(body as string) as string
    if body = invalid or body = "" then return ""
    parsed = ParseJson(body)
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("error") then
        value = parsed.error
        if type(value) = "roString" and value <> "" then return value
    end if
    return ""
end function

' Minimal JSON string escaping for request bodies: quotes, backslash and the
' control characters are escaped; everything else passes through.
function MK_JsonEscape(value as string) as string
    out = ""
    ' Global Mid() is 1-based like the other global string functions. The
    ' roString.Mid() METHOD is zero-based: it would silently skip the first
    ' character (corrupting every username/password so /api/login always
    ' answered 401) and read past the end on the last iteration.
    for i = 1 to value.Len()
        ch = Mid(value, i, 1)
        if ch = "\"
            out = out + "\\"
        else if ch = """"
            out = out + "\"""
        else if ch = Chr(9)
            out = out + "\t"
        else if ch = Chr(10)
            out = out + "\n"
        else if ch = Chr(13)
            out = out + "\r"
        else
            out = out + ch
        end if
    end for
    return out
end function
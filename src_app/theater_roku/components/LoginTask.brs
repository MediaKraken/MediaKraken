' LoginTask: authenticate against POST /api/login and capture the renewed
' session cookie from the response headers.
' Runs on a Task thread; only reads/writes its own interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    username = m.top.username
    password = m.top.password
    if serverUrl = invalid or serverUrl = ""
        m.top.result = failure(0, "server URL is empty")
        return
    end if
    if username = invalid or username = ""
        m.top.result = failure(0, "username is empty")
        return
    end if
    if password = invalid
        m.top.result = failure(0, "password is empty")
        return
    end if

    ' The origin (server base, no trailing slash) doubles as the URL base so a
    ' trailing slash in the configured URL cannot produce a "//api/login".
    origin = MK_ServerOrigin(serverUrl)
    url = origin + "/api/login"
    body = "{""username"":""" + MK_JsonEscape(username) + """,""password"":""" + MK_JsonEscape(password) + """}"

    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    transfer.addHeader("Content-Type", "application/json")
    ' The server's same-origin middleware rejects state-changing POSTs whose
    ' Origin does not match MKWEBAPP_ALLOWED_ORIGINS; the configured server
    ' base (no trailing slash) is what an admin would list there.
    transfer.addHeader("Origin", origin)
    ' Keep the JSON error body on 401/403/500 so its message can be shown.
    transfer.retainBodyOnError(true)

    if not transfer.asyncPostFromString(body)
        m.top.result = failure(0, "asyncPostFromString failed for " + url)
        return
    end if

    timeoutMs = 15000
    msg = wait(timeoutMs, port)
    if msg = invalid
        transfer.asyncCancel()
        m.top.result = failure(0, "request timed out after " + timeoutMs.toStr() + "ms")
        return
    end if

    if type(msg) <> "roUrlEvent"
        m.top.result = failure(0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    responseBody = msg.getString()
    if code <> 200
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(responseBody)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(code, detail)
        return
    end if

    ' The session cookie is the only Set-Cookie on this response. Echo its
    ' name=value pair back verbatim on later requests (attributes stripped).
    cookie = extractSetCookieValue(msg.GetResponseHeaders())
    if cookie = ""
        m.top.result = failure(code, "server returned no session cookie")
        return
    end if

    userId = 0
    parsed = ParseJson(responseBody)
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("user_id")
        userId = parsed.user_id
    end if

    m.top.result = {
        ok: true,
        cookie: cookie,
        userId: userId,
        code: code,
        detail: ""
    }
end sub

function failure(code as integer, detail as string) as object
    return {
        ok: false,
        cookie: "",
        userId: 0,
        code: code,
        detail: detail
    }
end function

' Pull the "name=value" session cookie out of the response headers. The http
' crate normalizes wire header names to lowercase, and BrightScript
' associative-array keys are case-insensitive, but probe both spellings in
' case an intermediary rewrites the header. Only the part before the first
' ';' is kept: Path/HttpOnly/SameSite attributes are not sent back by the
' client and the cookie crate decodes the value on receipt either way.
function extractSetCookieValue(headers as object) as string
    if headers = invalid then return ""
    raw = invalid
    for each name in ["set-cookie", "Set-Cookie"]
        raw = headers.lookup(name)
        if raw <> invalid and raw <> "" then exit for
    end for
    if raw = invalid then return ""
    raw = raw.Trim()
    semi = Instr(1, raw, ";")
    if semi > 0 then raw = raw.Left(semi - 1)
    raw = raw.Trim()
    if raw = "" or Instr(1, raw, "=") = 0 then return ""
    return raw
end function
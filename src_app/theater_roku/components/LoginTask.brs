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

    ' The server's session layer appends TWO Set-Cookie headers to every
    ' response: the session cookie (session=<id>) plus a removal cookie for
    ' the unused "store" boolean (store=, empty value). GetResponseHeaders()
    ' returns an roAssociativeArray, which keeps only the LAST value per
    ' header name — the removal cookie — and storing that made every later
    ' request carry an empty session (anonymous user -> 401 -> sign-in
    ' loop). GetResponseHeadersArray() returns every header; pick the
    ' Set-Cookie with a non-empty value. Echo it back verbatim (attributes
    ' stripped) as the Cookie header on later requests.
    cookie = extractSetCookieValue(msg.GetResponseHeadersArray())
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

' Pull the session cookie out of the response headers array (the
' GetResponseHeadersArray() form: one {name: value} AA per header,
' duplicate header names included). Returns the first Set-Cookie
' "name=value" whose value is non-empty: the session cookie always
' carries the session id, while the store-cookie removal carries an
' empty one. Header-name lookup is case-insensitive (AA default), so
' lowercase wire names and title-case intermediaries both match.
function extractSetCookieValue(headersArray as object) as string
    if headersArray = invalid then return ""
    if type(headersArray) <> "roArray" then return ""
    for each header in headersArray
        if type(header) = "roAssociativeArray"
            cookie = sessionCookieFromHeader(header)
            if cookie <> "" then return cookie
        end if
    end for
    return ""
end function

' One header AA (a single name/value pair): the "name=value" of a Set-Cookie
' with a non-empty value, else "".
function sessionCookieFromHeader(header as object) as string
    for each name in header
        if LCase(name) = "set-cookie"
            return parseSetCookiePair(header.lookup(name))
        end if
    end for
    return ""
end function

' "name=value; attributes" -> "name=value"; "" when absent, not a string,
' malformed, or empty-valued (the store-cookie removal looks like "store=").
' Only the part before the first ';' is kept: Path/HttpOnly/SameSite
' attributes are not sent back by the client and the server's cookie crate
' decodes the value on receipt either way. type() is "roString" on Roku
' firmware; the "String" spelling only occurs in non-Roku test harnesses
' (dead code on device, keeps the logic testable off-device).
function parseSetCookiePair(raw as dynamic) as string
    if raw = invalid then return ""
    rawType = type(raw)
    if rawType <> "roString" and rawType <> "String" then return ""
    raw = raw.Trim()
    semi = Instr(1, raw, ";")
    if semi > 0 then raw = raw.Left(semi - 1)
    raw = raw.Trim()
    if raw = "" or Instr(1, raw, "=") = 0 then return ""
    if Instr(1, raw, "=") = raw.Len() then return ""
    return raw
end function
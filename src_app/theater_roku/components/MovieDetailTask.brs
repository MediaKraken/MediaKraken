' MovieDetailTask: fetch one movie's detail document from the MediaKraken
' server (GET /api/catalog/movie/<media guid>, authenticated with the
' session cookie). Runs on a Task thread; only reads/writes its own
' interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    mediaGuid = m.top.mediaGuid
    cookie = m.top.cookie
    if serverUrl = invalid or serverUrl = "" then
        m.top.result = failure("", 0, "server URL is empty")
        return
    end if
    if mediaGuid = invalid or mediaGuid = "" then
        m.top.result = failure("", 0, "media guid is empty")
        return
    end if

    url = MK_ServerOrigin(serverUrl) + "/api/catalog/movie/" + urlEncode(mediaGuid)

    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    if cookie <> invalid and cookie <> "" then
        transfer.addHeader("Cookie", cookie)
    end if
    ' Keep the JSON error body on 401/404/500 so its message can be shown.
    transfer.retainBodyOnError(true)

    if not transfer.asyncGetToString() then
        m.top.result = failure(mediaGuid, 0, "asyncGetToString failed for " + url)
        return
    end if

    timeoutMs = 15000
    msg = wait(timeoutMs, port)
    if msg = invalid then
        transfer.asyncCancel()
        m.top.result = failure(mediaGuid, 0, "request timed out after " + timeoutMs.toStr() + "ms")
        return
    end if

    if type(msg) <> "roUrlEvent" then
        m.top.result = failure(mediaGuid, 0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    body = msg.getString()
    if code <> 200 then
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(body)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(mediaGuid, code, detail)
        return
    end if

    parsed = ParseJson(body)
    if type(parsed) <> "roAssociativeArray" then
        m.top.result = failure(mediaGuid, code, "detail response did not parse")
        return
    end if

    m.top.result = {
        ok: true,
        guid: mediaGuid,
        movie: parsed,
        code: code,
        detail: ""
    }
end sub

function failure(guid as dynamic, code as integer, detail as string) as object
    g = ""
    if guid <> invalid then g = guid
    return {
        ok: false,
        guid: g,
        movie: invalid,
        code: code,
        detail: detail
    }
end function

function urlEncode(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function
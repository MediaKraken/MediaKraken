' WatchedTask: best-effort POST /api/catalog/movie/<media guid>/watched so
' the server marks the movie watched for this user when a playback runs to
' its end (the channel's 100%-viewed rule). Like the transcode stop, a
' failed request only leaves the watched flag unset, so the scene never
' blocks on the result. Runs on a Task thread; only reads/writes its own
' interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    cookie = m.top.cookie
    mediaGuid = m.top.mediaGuid
    if serverUrl = invalid or serverUrl = ""
        m.top.result = failure(0, "server URL is empty")
        return
    end if
    if mediaGuid = invalid or mediaGuid = ""
        m.top.result = failure(0, "media guid is empty")
        return
    end if

    ' The Origin header satisfies the server's same-origin middleware, which
    ' guards every state-changing request.
    url = MK_ServerOrigin(serverUrl) + "/api/catalog/movie/" + urlEscape(mediaGuid) + "/watched"
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    transfer.addHeader("Origin", MK_ServerOrigin(serverUrl))
    if cookie <> invalid and cookie <> "" then transfer.addHeader("Cookie", cookie)
    transfer.retainBodyOnError(true)

    if not transfer.asyncPostFromString("") then
        m.top.result = failure(0, "asyncPostFromString failed for " + url)
        return
    end if

    msg = wait(10000, port)
    if msg = invalid
        transfer.asyncCancel()
        m.top.result = failure(0, "watched timed out")
        return
    end if
    if type(msg) <> "roUrlEvent"
        m.top.result = failure(0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    if code <> 200
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(msg.getString())
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(code, detail)
        return
    end if

    m.top.result = {
        ok: true,
        code: code,
        detail: ""
    }
end sub

function urlEscape(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function

function failure(code as integer, detail as string) as object
    return {
        ok: false,
        code: code,
        detail: detail
    }
end function
' HlsStopTask: best-effort POST /user/playback/hls/stop?media=<guid> so the
' transcode pod can tear the session down when playback ends. Like the web
' player's stop beacon, a failed request only delays cleanup (the pod sweeps
' stale session directories by age), so the scene never blocks on the result.
' Runs on a Task thread; only reads/writes its own interface fields.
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
    url = MK_ServerOrigin(serverUrl) + "/user/playback/hls/stop?media=" + urlEscape(mediaGuid)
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
        m.top.result = failure(0, "hls/stop timed out")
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
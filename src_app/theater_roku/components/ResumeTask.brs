' ResumeTask: GET /user/playback/position?media=<guid> — the saved resume
' position (seconds) for this user. Best effort with a short timeout: it
' runs before playback starts, and a failure just starts from the beginning.
' Runs on a Task thread; only reads/writes its own interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    cookie = m.top.cookie
    mediaGuid = m.top.mediaGuid
    if serverUrl = invalid or serverUrl = ""
        m.top.result = failure(mediaGuid, 0, "server URL is empty")
        return
    end if
    if mediaGuid = invalid or mediaGuid = ""
        m.top.result = failure(mediaGuid, 0, "media guid is empty")
        return
    end if

    url = MK_ServerOrigin(serverUrl) + "/user/playback/position?media=" + urlEscape(mediaGuid)
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    if cookie <> invalid and cookie <> "" then transfer.addHeader("Cookie", cookie)
    transfer.retainBodyOnError(true)

    if not transfer.asyncGetToString() then
        m.top.result = failure(mediaGuid, 0, "asyncGetToString failed for " + url)
        return
    end if

    ' Short timeout on purpose: playback waits for this result, and a miss
    ' only means starting from the beginning.
    timeoutMs = 3000
    msg = wait(timeoutMs, port)
    if msg = invalid then
        transfer.asyncCancel()
        m.top.result = failure(mediaGuid, 0, "position read timed out")
        return
    end if
    if type(msg) <> "roUrlEvent" then
        m.top.result = failure(mediaGuid, 0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    if code <> 200
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(msg.getString())
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(mediaGuid, code, detail)
        return
    end if

    ' The endpoint answers { "ok": true, "position": <seconds> }. Roku
    ' firmware types ParseJson numbers as roInt; the other numeric
    ' spellings cover the non-Roku test harnesses.
    position = 0
    parsed = ParseJson(msg.getString())
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("position")
        value = parsed.position
        if type(value) = "roInt" or type(value) = "roInteger" or type(value) = "roLongInteger"
            position = value
        else if type(value) = "roFloat" or type(value) = "roDouble"
            position = Int(value)
        end if
    end if
    if position < 0 then position = 0

    m.top.result = {
        ok: true,
        guid: mediaGuid,
        position: position,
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
        position: 0,
        code: code,
        detail: detail
    }
end function

function urlEscape(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function
' PositionTask: reports the player's position every intervalMs milliseconds
' while playback runs, so the server can resume it later (ResumeTask reads
' it back on the next start). The scene spawns it only once the player has
' content and control="play", so it can never exit on a pre-playback state
' (on the retry path that is the previous attempt's "error", which silently
' lost this session's positions). The exit checks still run once per second
' inside the sleep — after the wait, so the field read cannot race the
' scene's control write — a finished or stopped player must be noticed
' quickly, or a task orphaned by a back-to-back playback would keep
' reporting the new player's progress against the old media guid. No final
' report on exit — a natural finish resets the stored position through the
' watched mark, and a manual stop loses at most one interval of granularity
' (the periodic reports are the resume points).
' Runs on a Task thread; only reads/writes its own interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    cookie = m.top.cookie
    mediaGuid = m.top.mediaGuid
    player = m.top.player
    intervalMs = m.top.intervalMs
    if serverUrl = invalid or serverUrl = ""
        m.top.result = failure(0, "server URL is empty")
        return
    end if
    if mediaGuid = invalid or mediaGuid = ""
        m.top.result = failure(0, "media guid is empty")
        return
    end if
    if player = invalid
        m.top.result = failure(0, "player node is missing")
        return
    end if
    if intervalMs = invalid or intervalMs <= 0 then intervalMs = 15000

    origin = MK_ServerOrigin(serverUrl)
    url = origin + "/user/playback/position"
    port = CreateObject("roMessagePort")
    chunkMs = 1000
    running = true
    while running
        ' Report the current position on the interval boundary (0 means
        ' nothing has played yet — skip those ticks).
        state = player.state
        if state = "playing" or state = "buffering" or state = "paused"
            position = player.position
            if position <> invalid and position > 0
                postPosition(origin, url, cookie, mediaGuid, Int(position))
            end if
        end if
        ' Sleep the interval in one-second chunks so the exit conditions
        ' below are re-checked often (see the header comment). The wait
        ' runs before the first check: the task starts right after the
        ' scene sets the player's content and control, and an immediate
        ' control read could still see the pre-play value and exit.
        sleptMs = 0
        while running and sleptMs < intervalMs
            wait(chunkMs, port)
            sleptMs = sleptMs + chunkMs
            state = player.state
            if state = "finished" or state = "error"
                running = false
            else
                control = player.control
                if control = invalid or control = "stop" then running = false
            end if
        end while
    end while

    m.top.result = { ok: true, code: 0, detail: "" }
end sub

' One best-effort POST of the position. A failed tick only loses that
' report; the next interval reports again. The Origin header satisfies the
' server's same-origin middleware, which guards state-changing requests.
sub postPosition(origin as string, url as string, cookie as string, mediaGuid as string, position as integer)
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url + "?media=" + urlEscape(mediaGuid) + "&position=" + position.toStr())
    transfer.addHeader("Accept", "application/json")
    transfer.addHeader("Origin", origin)
    if cookie <> invalid and cookie <> "" then transfer.addHeader("Cookie", cookie)
    transfer.retainBodyOnError(true)
    if not transfer.asyncPostFromString("") then return
    ' The response is not read: the result is not actionable here.
    wait(5000, port)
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
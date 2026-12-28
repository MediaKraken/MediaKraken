' HlsStartTask: ask the server to start (or restart) the HLS transcode for
' one media guid, then wait until the playlists are actually served.
'
' POST /user/playback/hls/start?media=<guid> answers { ok: true,
' playlist_url: "/user/playback/hls/<guid>/<selection>/master.m3u8?token=…" }
' when the server has MKWEBAPP_SIGNING_KEY set; the token authorizes every
' nested playlist/segment fetch without a session cookie. The transcode pod
' writes the master playlist only once the encoders have spawned (and a
' variant only after the first segment), and a 404 manifest is a fatal
' player error — so, exactly like the web player, this task polls the master
' and the first variant playlist before reporting success.
'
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

    base = MK_ServerOrigin(serverUrl)

    ' 1) Start the transcode. The Origin header satisfies the server's
    ' same-origin middleware, which guards every state-changing request.
    ' The Roku player decodes AAC stereo only: declare the capability so
    ' the transcode downmixes 5.1/7.1 sources to what the player can
    ' actually play (a track the player rejects surfaces as the
    ' "no valid bitrates" error mid-playback).
    url = base + "/user/playback/hls/start?media=" + urlEscape(mediaGuid)
    url = url + "&acodec=aac&achannels=2"
    ' Declare the device model so the server can map the audio capability:
    ' achannels=2 is the baseline every Roku can do (stereo AAC), and the
    ' model number (e.g. "4630X" for a Premiere+) names hardware that can
    ' decode more — the server upgrades the channel count for known models.
    deviceInfo = CreateObject("roDeviceInfo")
    deviceModel = deviceInfo.GetModel()
    if deviceModel <> invalid and deviceModel <> ""
        url = url + "&model=" + urlEscape(deviceModel)
    end if
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    transfer.addHeader("Origin", base)
    if cookie <> invalid and cookie <> "" then transfer.addHeader("Cookie", cookie)
    transfer.retainBodyOnError(true)

    if not transfer.asyncPostFromString("") then
        m.top.result = failure(0, "asyncPostFromString failed for " + url)
        return
    end if

    msg = wait(15000, port)
    if msg = invalid
        transfer.asyncCancel()
        m.top.result = failure(0, "hls/start timed out")
        return
    end if
    if type(msg) <> "roUrlEvent"
        m.top.result = failure(0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    body = msg.getString()
    ' Temporary diagnostics for the missing-playlist-URL hunt: the exact
    ' response this task sees. body[:100] stops before the signed token
    ' (the JSON prefix + 36-char guid run to ~char 110), so nothing secret
    ' lands in the debug console (telnet <roku> 8085).
    print("MK-DBG: hls/start code=" + code.toStr() + " bodylen=" + body.Len().toStr())
    if code = 200
        diag = ParseJson(body)
        diagType = type(diag)
        hasPlaylist = false
        if diagType = "roAssociativeArray"
            hasPlaylist = diag.DoesExist("playlist_url")
        end if
        print("MK-DBG: hls/start parsed=" + diagType + " hasPlaylist=" + hasPlaylist.toStr())
        if hasPlaylist
            pv = diag.playlist_url
            pvType = type(pv)
            print("MK-DBG: playlist_url type=" + pvType)
            if pvType = "roString" or pvType = "String"
                print("MK-DBG: playlist_url len=" + pv.Len().toStr())
            end if
        end if
        print("MK-DBG: hls/start body[:100]=" + Left(body, 100))
    end if
    if code <> 200
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(body)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(code, detail)
        return
    end if

    parsed = ParseJson(body)
    playlistUrl = ""
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("playlist_url")
        value = parsed.playlist_url
        ' Roku firmware types ParseJson strings as roString; the "String"
        ' spelling also covers non-Roku test harnesses. Numbers/bools are
        ' not URLs and stay out.
        if type(value) = "roString" or type(value) = "String" then playlistUrl = value
    end if
    if playlistUrl = ""
        ' The server only signs playlist URLs when MKWEBAPP_SIGNING_KEY is
        ' set; without one the Roku player cannot fetch anything.
        m.top.result = failure(code, "server has no playlist URL (set MKWEBAPP_SIGNING_KEY)")
        return
    end if

    ' 2) Wait for the master playlist, then the first variant playlist.
    ' The budget covers the whole ffmpeg spin-up on a slow source (probe,
    ' decoder init, first-segment encode over SMB can each take tens of
    ' seconds). The transcode keeps running after this task gives up, so a
    ' too-short wait just means the next play attempt finds it already
    ' warmed — wait it out instead of making the user retry.
    masterUrl = base + playlistUrl
    started = CreateObject("roDateTime")
    deadline = started.AsSeconds() + 180
    variantUrl = ""
    ready = false
    while not ready
        now = CreateObject("roDateTime").AsSeconds()
        if now >= deadline then exit while
        if variantUrl = "" then
            masterResp = httpGet(masterUrl, cookie)
            if masterResp.code = 200 then
                variantUrl = firstVariantUrl(masterResp.body, masterUrl)
            end if
        end if
        if variantUrl <> "" then
            variantResp = httpGet(variantUrl, cookie)
            ' A 200 alone is not "ready": the web app can answer a read
            ' that caught ffmpeg mid-rewrite with a 200 and a truncated
            ' body, and a player handed a playlist it cannot parse fails
            ' the level outright. Only a body carrying the #EXTM3U header
            ' counts — and waiting for one guarantees the web app's
            ' last-good cache holds a complete entry for this session
            ' before the player starts fetching.
            if variantResp.code = 200 and Left(variantResp.body, 7) = "#EXTM3U" then
                ready = true
            end if
        end if
        mkSleep(500)
    end while
    if not ready then
        m.top.result = failure(0, "the transcode did not start in time")
        return
    end if

    m.top.result = {
        ok: true,
        playlistUrl: playlistUrl,
        code: code,
        detail: ""
    }
end sub

' One GET against url; { code: http status, body: response text }. The code
' is 0 when the request itself failed or timed out. Runs on the task thread,
' so the blocking wait is fine here.
function httpGet(url as string, cookie as string) as object
    result = { code: 0, body: "" }
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "*/*")
    if cookie <> invalid and cookie <> "" then transfer.addHeader("Cookie", cookie)
    transfer.retainBodyOnError(true)
    if not transfer.asyncGetToString() then return result
    msg = wait(5000, port)
    if msg = invalid
        transfer.asyncCancel()
        return result
    end if
    if type(msg) <> "roUrlEvent" then return result
    result.code = msg.getResponseCode()
    result.body = msg.getString()
    return result
end function

' The first variant playlist URI from a master playlist, resolved against
' the master URL: the line following the first #EXT-X-STREAM-INF tag, which
' is either absolute or relative to the master's directory. Returns "" when
' the master carries no (yet) variant. Mirrors the web player's parser.
function firstVariantUrl(masterBody as string, masterUrl as string) as string
    if masterBody = invalid or masterBody = "" then return ""
    lines = masterBody.Split(Chr(10))
    for i = 0 to lines.Count() - 2
        line = lines[i].Trim()
        ' "#EXT-X-STREAM-INF" is exactly 17 characters; a longer Left()
        ' would include the ":" and never match.
        if Left(line, 17) = "#EXT-X-STREAM-INF" then
            candidate = lines[i + 1].Trim()
            if candidate = "" then exit for
            if Left(candidate, 7) = "http://" or Left(candidate, 8) = "https://" then
                return candidate
            end if
            ' Relative URI: resolve against the master URL's directory.
            ' The variable must not be named "pos": Pos is a BrightScript
            ' reserved word and the compiler rejects it as an identifier.
            lastSlash = 0
            ' Global Mid() is 1-based (the roString.Mid() method is
            ' zero-based and would make lastSlash one short, dropping the
            ' directory's trailing "/" from the resolved URL).
            for j = 1 to masterUrl.Len()
                if Mid(masterUrl, j, 1) = "/" then lastSlash = j
            end for
            if lastSlash = 0 then return ""
            return masterUrl.Left(lastSlash) + candidate
        end if
    end for
    return ""
end function

' Block the task thread for ms milliseconds: waiting on a port that never
' receives a message is the only portable pause in BrightScript.
sub mkSleep(ms as integer)
    port = CreateObject("roMessagePort")
    wait(ms, port)
end sub

function urlEscape(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function

function failure(code as integer, detail as string) as object
    return {
        ok: false,
        playlistUrl: "",
        code: code,
        detail: detail
    }
end function
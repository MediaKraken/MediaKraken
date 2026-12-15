' ChaptersTask: GET /api/catalog/movie/<guid>/chapters — the chapter markers
' of the media file behind a guid. Runs alongside the transcode start so the
' * key can skip chapters without waiting on the network mid-playback. Best
' effort: a failure (or media without chapters) leaves an empty list and the
' chapter keys do nothing.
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

    url = MK_ServerOrigin(serverUrl) + "/api/catalog/movie/" + urlEscape(mediaGuid) + "/chapters"
    port = CreateObject("roMessagePort")
    transfer = CreateObject("roUrlTransfer")
    transfer.setMessagePort(port)
    transfer.setCertificatesFile("common:/certs/ca-bundle.crt")
    transfer.initClientCertificates()
    transfer.setUrl(url)
    transfer.addHeader("Accept", "application/json")
    if cookie <> invalid and cookie <> ""
        transfer.addHeader("Cookie", cookie)
    end if
    ' Keep the JSON error body on 401/404/500 so its message can be shown.
    transfer.retainBodyOnError(true)

    if not transfer.asyncGetToString()
        m.top.result = failure(mediaGuid, 0, "asyncGetToString failed for " + url)
        return
    end if

    timeoutMs = 10000
    msg = wait(timeoutMs, port)
    if msg = invalid
        transfer.asyncCancel()
        m.top.result = failure(mediaGuid, 0, "chapters read timed out after " + timeoutMs.toStr() + "ms")
        return
    end if
    if type(msg) <> "roUrlEvent"
        m.top.result = failure(mediaGuid, 0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    body = msg.getString()
    if code <> 200
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(body)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(mediaGuid, code, detail)
        return
    end if

    ' The endpoint answers { "guid": ..., "chapters": [ { "position":
    ' <seconds>, "title": "..." } ] }. Positions arrive as JSON numbers;
    ' Roku firmware types them roFloat/roDouble (or the roInt spellings for
    ' whole seconds) — coerce every spelling to a float so the player's
    ' seek field gets one consistent type. Entries without a usable,
    ' non-negative position are dropped.
    chapters = []
    parsed = ParseJson(body)
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("chapters") and type(parsed.chapters) = "roArray"
        for each entry in parsed.chapters
            if type(entry) = "roAssociativeArray"
                position = invalid
                value = entry.position
                if type(value) = "roInt" or type(value) = "roInteger" or type(value) = "roLongInteger" or type(value) = "roFloat" or type(value) = "roDouble"
                    ' * 1.0 normalizes every numeric spelling to a float.
                    position = value * 1.0
                end if
                if position <> invalid and position >= 0
                    title = ""
                    if entry.DoesExist("title") and (type(entry.title) = "roString" or type(entry.title) = "String") then title = entry.title
                    chapters.push({ position: position, title: title })
                end if
            end if
        end for
    end if

    m.top.result = {
        ok: true,
        guid: mediaGuid,
        chapters: chapters,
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
        chapters: [],
        code: code,
        detail: detail
    }
end function

function urlEscape(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function
' CatalogTask: fetch one category's title listing from the MediaKraken
' server (GET /api/catalog/<category>, authenticated with the session cookie).
' Runs on a Task thread; only reads/writes its own interface fields.
sub init()
    m.top.functionName = "execute"
end sub

sub execute()
    serverUrl = m.top.serverUrl
    category = m.top.category
    cookie = m.top.cookie
    if serverUrl = invalid or serverUrl = "" then
        m.top.result = failure(category, 0, "server URL is empty")
        return
    end if
    if category = invalid or category = "" then
        m.top.result = failure(category, 0, "category is empty")
        return
    end if

    url = MK_ServerOrigin(serverUrl) + "/api/catalog/" + urlEncode(category)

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
        m.top.result = failure(category, 0, "asyncGetToString failed for " + url)
        return
    end if

    timeoutMs = 15000
    msg = wait(timeoutMs, port)
    if msg = invalid then
        transfer.asyncCancel()
        m.top.result = failure(category, 0, "request timed out after " + timeoutMs.toStr() + "ms")
        return
    end if

    if type(msg) <> "roUrlEvent" then
        m.top.result = failure(category, 0, "unexpected event " + type(msg))
        return
    end if

    code = msg.getResponseCode()
    body = msg.getString()
    if code <> 200 then
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(body)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(category, code, detail)
        return
    end if

    ' The endpoint answers { "category": ..., "items": [ ... ] }.
    parsed = ParseJson(body)
    items = []
    if type(parsed) = "roAssociativeArray" and parsed.DoesExist("items") and type(parsed.items) = "roArray" then
        items = parsed.items
    end if

    m.top.result = {
        ok: true,
        category: category,
        items: items,
        code: code,
        detail: ""
    }
end sub

function failure(category as dynamic, code as integer, detail as string) as object
    cat = ""
    if category <> invalid then cat = category
    return {
        ok: false,
        category: cat,
        items: [],
        code: code,
        detail: detail
    }
end function

function urlEncode(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function
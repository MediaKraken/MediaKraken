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
    ' Watch-status filter ("" = everything). Read up front so every result
    ' path — including the failures below — can echo it.
    status = ""
    if type(m.top.status) = "roString" or type(m.top.status) = "String" then status = m.top.status
    if serverUrl = invalid or serverUrl = "" then
        m.top.result = failure(category, 0, "server URL is empty", 0, status)
        return
    end if
    if category = invalid or category = "" then
        m.top.result = failure(category, 0, "category is empty", 0, status)
        return
    end if

    url = MK_ServerOrigin(serverUrl) + "/api/catalog/" + urlEncode(category)
    ' One page of the listing. Invalid/absent values fall back to the
    ' server's defaults (offset 0, the whole-library limit), so an old
    ' caller setting only category still gets a full listing.
    pageOffset = 0
    pageLimit = 0
    if type(m.top.offset) = "roInt" or type(m.top.offset) = "Integer" then pageOffset = m.top.offset
    if type(m.top.limit) = "roInt" or type(m.top.limit) = "Integer" then pageLimit = m.top.limit
    url = url + "?offset=" + pageOffset.toStr() + "&limit=" + pageLimit.toStr() + "&status=" + urlEncode(status)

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
        m.top.result = failure(category, 0, "asyncGetToString failed for " + url, pageOffset, status)
        return
    end if

    timeoutMs = 15000
    msg = wait(timeoutMs, port)
    if msg = invalid then
        transfer.asyncCancel()
        m.top.result = failure(category, 0, "request timed out after " + timeoutMs.toStr() + "ms", pageOffset, status)
        return
    end if

    if type(msg) <> "roUrlEvent" then
        m.top.result = failure(category, 0, "unexpected event " + type(msg), pageOffset, status)
        return
    end if

    code = msg.getResponseCode()
    body = msg.getString()
    if code <> 200 then
        detail = "HTTP " + code.toStr() + " from server"
        errorMessage = MK_JsonErrorText(body)
        if errorMessage <> "" then detail = errorMessage
        m.top.result = failure(category, code, detail, pageOffset, status)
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
        status: status,
        items: items,
        offset: pageOffset,
        code: code,
        detail: ""
    }
end sub

function failure(category as dynamic, code as integer, detail as string, offset as integer, status as string) as object
    cat = ""
    if category <> invalid then cat = category
    return {
        ok: false,
        category: cat,
        status: status,
        items: [],
        offset: offset,
        code: code,
        detail: detail
    }
end function

function urlEncode(value as string) as string
    transfer = CreateObject("roUrlTransfer")
    return transfer.escape(value)
end function
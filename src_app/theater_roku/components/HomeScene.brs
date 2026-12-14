' HomeScene: the single scene of the channel, with four view states:
' "login", "categories", "movies" and "playing". Roku guidance is one
' roSGScreen + one Scene with child view Groups (ifSGScreen has no
' closeScene, and multiple Scene instances leak), so sign-in is a view
' state here rather than a separate scene.
'
' Flow: no session cookie -> login view (username dialog, password dialog,
' LoginTask). With a cookie -> categories grid -> movie grid (CatalogTask)
' -> playback (HlsStartTask + Video node, HLS). Any 401 clears the cookie
' and returns to the login view.
sub init()
    ' Static category list mirroring theater_tizen's layout. Only "movie"
    ' has a server endpoint in v1; the other tiles explain themselves.
    m.categories = [
        { title: "Movies",        slug: "movie",        icon: "cat-movie",     available: true }
        { title: "Music",         slug: "music",        icon: "cat-music",     available: false }
        { title: "TV",            slug: "tv",           icon: "cat-tv",        available: false }
        { title: "Sports",        slug: "sports",       icon: "cat-sports",    available: false }
        { title: "Live TV",       slug: "livetv",       icon: "cat-livetv",    available: false }
        { title: "Image Gallery", slug: "imagegallery", icon: "cat-photo",     available: false }
        { title: "Games",         slug: "games",        icon: "cat-games",     available: false }
        { title: "Books",         slug: "books",        icon: "cat-books",     available: false }
        { title: "iRadio",        slug: "iradio",       icon: "cat-radio",     available: false }
        { title: "Home Movies",   slug: "home_media",   icon: "cat-homemovie", available: false }
        { title: "3D",            slug: "3D",           icon: "cat-3d",        available: false }
        { title: "Internet",      slug: "internet",     icon: "cat-internet",  available: false }
    ]

    m.loginGroup = m.top.findNode("loginGroup")
    m.loginHint = m.top.findNode("loginHint")
    m.loginStatus = m.top.findNode("loginStatus")
    m.categoriesGroup = m.top.findNode("categoriesGroup")
    m.catServer = m.top.findNode("catServer")
    m.catStatus = m.top.findNode("catStatus")
    m.categoriesGrid = m.top.findNode("categoriesGrid")
    m.moviesGroup = m.top.findNode("moviesGroup")
    m.movTitle = m.top.findNode("movTitle")
    m.movStatus = m.top.findNode("movStatus")
    m.moviesGrid = m.top.findNode("moviesGrid")
    m.playerGroup = m.top.findNode("playerGroup")
    m.player = m.top.findNode("player")
    m.playbackBusy = m.top.findNode("playbackBusy")
    m.playbackLabel = m.top.findNode("playbackLabel")

    m.categoriesGrid.content = buildCategoryContent()
    m.categoriesGrid.observeField("itemSelected", "onCategorySelected")
    m.moviesGrid.observeField("itemSelected", "onMovieSelected")
    m.player.observeField("state", "onPlayerState")

    m.view = ""
    m.cookie = MK_GetSessionCookie()
    m.currentCategory = invalid
    m.movieItems = []
    m.playingGuid = ""
    m.pendingDeepLink = ""

    ' Per-dialog state: each buttonSelected handler records the chosen index
    ' (plus any typed text); each wasClosed handler consumes it. A value of
    ' -1 means the dialog was dismissed with Back/Home instead of a button.
    m.loginUserChoice = -1
    m.loginUserText = ""
    ' True while the username dialog hands off to the password dialog: the
    ' hand-off runs in the button handler (see onLoginUserButton), so the
    ' wasClosed observer must not repeat it.
    m.loginHandoff = false
    m.loginPassChoice = -1
    m.loginPassText = ""
    ' Login-task context consumed by onLoginResult: whether this attempt is
    ' the automatic saved-login sign-in, whether the user asked to remember
    ' the credentials, and the pending credentials (kept until the result so
    ' they are stored only after a successful sign-in).
    m.loginIsAuto = false
    m.loginRemember = false
    m.loginPendingUser = ""
    m.loginPendingPass = ""
    m.serverChoice = -1
    m.serverText = ""
    m.errorChoice = -1
    m.errorAction = ""

    m.loginTask = invalid
    m.catalogTask = invalid
    m.hlsStartTask = invalid
    m.hlsStopTask = invalid

    m.top.observeField("deepLinkContentId", "onDeepLink")

    ' Baseline focus on the scene itself so onKeyEvent fires even when no
    ' child node can hold focus (the login view has none). Grids and the
    ' Video node take focus over it as the views change.
    m.top.setFocus(true)

    if m.cookie <> ""
        showCategories()
    else
        showLogin()
        remembered = MK_GetRememberedLogin()
        if remembered <> invalid and remembered.url = MK_GetServerUrl()
            ' Saved login for this server: sign in without the dialogs.
            runLoginTask(remembered.user, remembered.pass, true, false)
            m.loginStatus.text = "Signing in with saved login..."
        else
            showLoginUserDialog()
        end if
    end if

    ' Temporary diagnostics (remove once the login flow is verified): these
    ' prints land in the debug console (telnet 8085), never on screen.
    ' The build stamp shows at launch which channel zip is installed, so a
    ' sideload that did not take cannot be mistaken for a fixed build.
    print("MK-DBG: channel build=player-diagnostics")
    print("MK-DBG: init done view=" + m.view + " cookie=" + (m.cookie <> "").toStr())
end sub

' ---------------------------------------------------------------- views ---

sub showLogin()
    m.view = "login"
    m.loginGroup.visible = true
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = false
    m.playerGroup.visible = false
    m.loginHint.text = "Sign in to " + MK_GetServerOrigin()
    m.loginStatus.text = "Press OK to sign in. Press * to change the server."
end sub

sub showCategories()
    m.view = "categories"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = true
    m.moviesGroup.visible = false
    m.playerGroup.visible = false
    m.catServer.text = "Server: " + MK_GetServerUrl()
    m.catStatus.text = "OK: open    *: server settings    Back: exit"
    m.categoriesGrid.setFocus(true)
end sub

sub showMovies()
    m.view = "movies"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = true
    m.playerGroup.visible = false
    if m.currentCategory <> invalid then m.movTitle.text = m.currentCategory.title
    m.moviesGrid.setFocus(true)
end sub

sub showPlaying()
    m.view = "playing"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = false
    m.playerGroup.visible = true
    m.playbackBusy.visible = true
    m.playbackLabel.text = "Starting playback..."
    ' Take focus off the (now hidden) movie grid and onto the Video node so
    ' the Back key keeps bubbling to onKeyEvent while the transcode starts.
    m.player.setFocus(true)
end sub

' ----------------------------------------------------------- categories ---

function buildCategoryContent() as object
    root = CreateObject("roSGNode", "ContentNode")
    for each entry in m.categories
        node = root.createChild("ContentNode")
        node.title = entry.title
        node.HDPosterUrl = "pkg:/images/" + entry.icon + ".png"
    end for
    return root
end function

sub onCategorySelected()
    index = m.categoriesGrid.itemSelected
    if index < 0 or index >= m.categories.Count() then return
    entry = m.categories[index]
    if entry.available
        m.currentCategory = entry
        m.movieItems = []
        m.moviesGrid.content = CreateObject("roSGNode", "ContentNode")
        showMovies()
        loadCatalog()
    else
        showErrorDialog("Not available", entry.title + " is not available on Roku yet.", "dismiss")
    end if
end sub

sub loadCatalog()
    ' Ignore re-entry for the same category while a fetch is in flight. A
    ' fetch for a different category is superseded: its result is dropped by
    ' the category check in onCatalogResult (the running task keeps itself
    ' alive through its own thread, so replacing the reference is safe).
    if m.catalogTask <> invalid and m.catalogTask.state = "run" and m.catalogTask.category = m.currentCategory.slug then return
    m.movStatus.text = "Loading titles..."
    task = CreateObject("roSGNode", "CatalogTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.category = m.currentCategory.slug
    task.observeField("result", "onCatalogResult")
    m.catalogTask = task
    task.control = "RUN"
end sub

sub onCatalogResult()
    task = m.catalogTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    ' Drop results of a fetch the user has navigated away from.
    if m.currentCategory = invalid or result.category <> m.currentCategory.slug then return
    m.catalogTask = invalid

    if not result.ok
        if result.code = 401 or result.code = 403
            showErrorDialog("Sign-in required", "Your session has expired. Please sign in again.", "relogin")
        else
            showErrorDialog("Could not load titles", result.detail, "dismiss")
        end if
        return
    end if

    content = CreateObject("roSGNode", "ContentNode")
    m.movieItems = []
    for each item in result.items
        if type(item) = "roAssociativeArray"
            title = ""
            if item.DoesExist("title") then title = item.title
            subtitle = ""
            if item.DoesExist("subtitle") then subtitle = item.subtitle
            poster = ""
            if item.DoesExist("poster") then poster = item.poster
            if poster = invalid or poster = "" then poster = "/static/image/Movie-icon.png"
            guid = ""
            if item.DoesExist("guid") then guid = item.guid

            node = content.createChild("ContentNode")
            node.title = title
            node.shortDescriptionLine1 = title
            node.shortDescriptionLine2 = subtitle
            node.HDPosterUrl = MK_GetServerOrigin() + poster
            m.movieItems.push({ guid: guid, title: title })
        end if
    end for
    m.moviesGrid.content = content

    count = m.movieItems.Count()
    noun = "titles"
    if count = 1 then noun = "title"
    m.movStatus.text = count.toStr() + " " + noun + "    OK: play    Back: categories"
end sub

' ------------------------------------------------------------- playback ---

sub onMovieSelected()
    index = m.moviesGrid.itemSelected
    if index < 0 or index >= m.movieItems.Count() then return
    entry = m.movieItems[index]
    if entry.guid = "" then return
    startPlayback(entry.guid)
end sub

sub startPlayback(guid as string)
    m.playingGuid = guid
    showPlaying()
    task = CreateObject("roSGNode", "HlsStartTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onHlsStartResult")
    m.hlsStartTask = task
    task.control = "RUN"
end sub

sub onHlsStartResult()
    task = m.hlsStartTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    m.hlsStartTask = invalid
    ' Last thing the tasks see before the Video node takes over: ok/code/
    ' detail pin down whether a failure is start-up or mid-playback.
    print("MK-DBG: hls start result ok=" + result.ok.toStr() + " code=" + result.code.toStr() + " detail=" + result.detail)

    if m.playingGuid = ""
        ' The user left the playback view while the transcode was starting;
        ' drop the result instead of playing behind the movie list.
        return
    end if
    m.playbackBusy.visible = false

    if result.ok and result.playlistUrl <> ""
        node = CreateObject("roSGNode", "ContentNode")
        node.url = MK_GetServerOrigin() + result.playlistUrl
        node.streamformat = "hls"
        m.player.content = node
        m.player.control = "play"
        m.player.setFocus(true)
        return
    end if

    ' Start-up failed: tear the session down first (so the view transition
    ' completes before the modal dialog grabs focus), then tell the user.
    detail = result.detail
    if detail = "" then detail = "Playback could not be started."
    finishPlayback()
    if result.code = 401 or result.code = 403
        showErrorDialog("Sign-in required", "Your session has expired. Please sign in again.", "relogin")
    else
        showErrorDialog("Playback failed", detail, "back-to-movies")
    end if
end sub

sub onPlayerState()
    state = m.player.state
    print("MK-DBG: player state=" + state)
    if state = "finished"
        finishPlayback()
    else if state = "error"
        code = m.player.errorCode
        msg = m.player.errorMsg
        if msg = invalid or msg = "" then msg = "The video could not be played (error " + code.toStr() + ")."
        ' The exact player failure the on-screen dialog shows: without
        ' this the debug console cannot tell a manifest rejection from a
        ' starvation timeout (the no-bitrates hunt).
        print("MK-DBG: player error code=" + code.toStr() + " msg=" + msg)
        finishPlayback()
        showErrorDialog("Playback error", msg, "back-to-movies")
    end if
end sub

sub finishPlayback()
    guid = m.playingGuid
    if guid = "" then return
    m.playingGuid = ""
    m.player.control = "stop"
    ' Best-effort session teardown: the server sweeps stale transcode
    ' sessions by age, so a failed stop only delays cleanup.
    task = CreateObject("roSGNode", "HlsStopTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onHlsStopResult")
    m.hlsStopTask = task
    task.control = "RUN"
    showMovies()
end sub

sub onHlsStopResult()
    ' Best effort: the result is not actionable; dropping the reference lets
    ' the task node be released.
    m.hlsStopTask = invalid
end sub

' --------------------------------------------------------------- login ---

sub showLoginUserDialog()
    dlg = CreateObject("roSGNode", "KeyboardDialog")
    dlg.title = "Sign in"
    dlg.message = "Enter your MediaKraken username"
    ' Prefill the previous attempt so a retry does not retype the username.
    dlg.text = m.loginUserText
    dlg.buttons = ["Next", "Cancel"]
    dlg.observeField("buttonSelected", "onLoginUserButton")
    dlg.observeField("wasClosed", "onLoginUserClosed")
    m.loginUserDialog = dlg
    m.top.dialog = dlg
    print("MK-DBG: username dialog shown")
end sub

sub onLoginUserButton()
    dlg = m.loginUserDialog
    if dlg = invalid then return
    m.loginUserChoice = dlg.buttonSelected
    if m.loginUserChoice = 0 then m.loginUserText = dlg.text
    print("MK-DBG: user button choice=" + m.loginUserChoice.toStr() + " textlen=" + m.loginUserText.Len().toStr())
    if m.loginUserChoice = 0 and m.loginUserText <> ""
        ' Hand off to the password dialog now, while this dialog is still
        ' open: setting the scene's dialog field displays the new dialog and
        ' the runtime auto-closes this one. Handing off from wasClosed
        ' instead never displayed on device - the closing dialog's teardown
        ' clears the dialog field after the set (the password dialog was
        ' assigned, then wiped, and keys fell through to the scene).
        m.loginHandoff = true
        showLoginPassDialog()
    else
        dlg.close = true
    end if
end sub

sub onLoginUserClosed()
    choice = m.loginUserChoice
    m.loginUserChoice = -1
    m.loginUserDialog = invalid
    print("MK-DBG: user dialog closed choice=" + choice.toStr())
    if m.loginHandoff
        ' Auto-closed by the password dialog replacement; the hand-off
        ' already ran in onLoginUserButton.
        m.loginHandoff = false
        return
    end if
    if choice = 0
        m.loginStatus.text = "The username is empty. Press OK to try again."
    end if
    ' Cancel or Back: stay on the login view (OK restarts, Back exits).
end sub

sub showLoginPassDialog()
    dlg = CreateObject("roSGNode", "KeyboardDialog")
    dlg.title = "Sign in"
    dlg.message = "Enter the password for " + m.loginUserText
    ' The middle button stores the credentials for one-tap startup and
    ' session-expiry reconnects (see MK_SaveRememberedLogin in Registry.brs).
    dlg.buttons = ["Sign in", "Sign in + remember", "Cancel"]
    dlg.observeField("buttonSelected", "onLoginPassButton")
    dlg.observeField("wasClosed", "onLoginPassClosed")
    m.loginPassDialog = dlg
    m.top.dialog = dlg
    ' Mask the entry via the secureMode flag of the TextEditBox inside the
    ' dialog's internal Keyboard node. Set it only AFTER the dialog is
    ' displayed and guard the access: the internal Keyboard/TextEditBox may
    ' not exist until the dialog is shown, and touching them earlier aborts
    ' this hand-off (the password dialog then never appears). Worst case
    ' without the mask the typed password is briefly visible - preferable
    ' to a dead login flow.
    kb = dlg.keyboard
    if kb <> invalid
        teb = kb.textEditBox
        if teb <> invalid then teb.secureMode = true
    end if
    print("MK-DBG: pass dialog shown keyboard=" + (dlg.keyboard <> invalid).toStr())
end sub

sub onLoginPassButton()
    dlg = m.loginPassDialog
    if dlg = invalid then return
    m.loginPassChoice = dlg.buttonSelected
    ' 0 = Sign in, 1 = Sign in + remember, 2 = Cancel.
    if m.loginPassChoice = 0 or m.loginPassChoice = 1 then m.loginPassText = dlg.text
    print("MK-DBG: pass button choice=" + m.loginPassChoice.toStr())
    dlg.close = true
end sub

sub onLoginPassClosed()
    choice = m.loginPassChoice
    m.loginPassChoice = -1
    password = m.loginPassText
    m.loginPassText = ""
    m.loginPassDialog = invalid
    print("MK-DBG: pass dialog closed choice=" + choice.toStr() + " pwlen=" + password.Len().toStr())
    if password = ""
        if choice = 0 or choice = 1
            m.loginStatus.text = "The password is empty. Press OK to try again."
        end if
        return
    end if
    if choice = 0
        runLoginTask(m.loginUserText, password, false, false)
    else if choice = 1
        runLoginTask(m.loginUserText, password, false, true)
    end if
    ' Cancel or Back: stay on the login view (OK restarts).
end sub

sub runLoginTask(username as string, password as string, isAuto as boolean, remember as boolean)
    if m.loginTask <> invalid and m.loginTask.state = "run" then return
    print("MK-DBG: login task starting auto=" + isAuto.toStr() + " remember=" + remember.toStr())
    m.loginIsAuto = isAuto
    m.loginRemember = remember
    m.loginPendingUser = username
    m.loginPendingPass = password
    m.loginStatus.text = "Signing in..."
    task = CreateObject("roSGNode", "LoginTask")
    task.serverUrl = MK_GetServerUrl()
    task.username = username
    task.password = password
    task.observeField("result", "onLoginResult")
    m.loginTask = task
    task.control = "RUN"
end sub

sub onLoginResult()
    task = m.loginTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    m.loginTask = invalid
    print("MK-DBG: login result ok=" + result.ok.toStr() + " code=" + result.code.toStr() + " detail=" + result.detail)

    isAuto = m.loginIsAuto
    remember = m.loginRemember
    pendingUser = m.loginPendingUser
    pendingPass = m.loginPendingPass
    m.loginPendingUser = ""
    m.loginPendingPass = ""

    if result.ok and result.cookie <> ""
        MK_SaveSessionCookie(result.cookie)
        m.cookie = result.cookie
        m.loginStatus.text = ""
        if remember
            ' Store the credentials only after a successful sign-in.
            MK_SaveRememberedLogin(MK_GetServerUrl(), pendingUser, pendingPass)
        else if not isAuto
            ' A plain sign-in replaces any previously remembered credentials.
            MK_ClearRememberedLogin()
        end if
        if m.pendingDeepLink <> ""
            guid = m.pendingDeepLink
            m.pendingDeepLink = ""
            startPlayback(guid)
        else
            showCategories()
        end if
        return
    end if

    if isAuto and (result.code = 401 or result.code = 403)
        ' The saved credentials were definitively rejected (password changed,
        ' or 2FA enabled on the account): stop offering them automatically.
        MK_ClearRememberedLogin()
    else if isAuto and pendingUser <> ""
        ' Network/server hiccup: keep the credentials for the next start, but
        ' prefill the username so the manual fallback is one dialog shorter.
        m.loginUserText = pendingUser
    end if

    detail = result.detail
    if detail = "" then detail = "The server rejected the sign-in."
    showErrorDialog("Sign-in failed", detail, "login-retry")
end sub

' -------------------------------------------------------------- dialogs ---

' action decides what happens when the dialog is dismissed:
'   "login-retry"   restart sign-in (bad credentials)
'   "relogin"       clear the session and restart sign-in (401)
'   "back-to-movies" / "dismiss"   nothing to do, the view is already right
sub showErrorDialog(title as string, message as string, action as string)
    dlg = CreateObject("roSGNode", "Dialog")
    dlg.title = title
    dlg.message = message
    dlg.buttons = ["OK"]
    dlg.observeField("buttonSelected", "onErrorButton")
    dlg.observeField("wasClosed", "onErrorClosed")
    m.errorDialog = dlg
    m.errorAction = action
    m.top.dialog = dlg
end sub

sub onErrorButton()
    dlg = m.errorDialog
    if dlg = invalid then return
    m.errorChoice = dlg.buttonSelected
    action = m.errorAction
    if action = "login-retry" or action = "relogin"
        ' Hand off to the login view now, while this dialog is still open
        ' (same race reason as onLoginUserButton: a hand-off from wasClosed
        ' gets wiped by the closing dialog's teardown). Showing the username
        ' dialog auto-closes this one.
        if action = "relogin"
            MK_ClearSessionCookie()
            m.cookie = ""
        end if
        showLogin()
        remembered = MK_GetRememberedLogin()
        if action = "relogin" and remembered <> invalid and remembered.url = MK_GetServerUrl()
            ' Session expired but the saved login is available: sign back in
            ' without retyping. onLoginResult falls back to the manual
            ' dialogs (and forgets the credentials) if that fails.
            runLoginTask(remembered.user, remembered.pass, true, false)
            m.loginStatus.text = "Session expired - signing in with saved login..."
            ' Close the error dialog. This is the only branch that shows no
            ' replacement dialog (the other swaps in the username dialog,
            ' which auto-closes this one), so an open dialog would linger
            ' over the sign-in: every further OK press re-triggered
            ' "relogin", clearing the cookie the silent sign-in had just
            ' saved and starting it over — the sign-in loop.
            dlg.close = true
        else
            showLoginUserDialog()
        end if
    else
        dlg.close = true
    end if
end sub

sub onErrorClosed()
    m.errorChoice = -1
    m.errorAction = ""
    m.errorDialog = invalid
    ' The login-retry/relogin hand-off already ran in onErrorButton; this
    ' only fires from the auto-close (or a Back/Home dismissal).
end sub

sub showServerDialog()
    dlg = CreateObject("roSGNode", "KeyboardDialog")
    dlg.title = "MediaKraken server URL"
    dlg.message = "Server base URL, e.g. https://mk.mediakraken.media"
    dlg.text = MK_GetServerUrl()
    dlg.buttons = ["Save", "Cancel"]
    dlg.observeField("buttonSelected", "onServerButton")
    dlg.observeField("wasClosed", "onServerClosed")
    m.serverDialog = dlg
    m.top.dialog = dlg
end sub

sub onServerButton()
    dlg = m.serverDialog
    if dlg = invalid then return
    m.serverChoice = dlg.buttonSelected
    if m.serverChoice = 0 then m.serverText = dlg.text
    if m.serverChoice <> 0
        dlg.close = true
        return
    end if
    url = m.serverText.Trim()
    m.serverText = ""
    if url.Left(7) <> "http://" and url.Left(8) <> "https://"
        showErrorDialog("Invalid server URL", "The URL must start with http:// or https://.", "dismiss")
        return
    end if
    MK_RegistryWrite("ServerUrl", url)
    ' The session cookie belongs to the old server; start over against the
    ' new one. Hand off to the login view now, while this dialog is still
    ' open (same race reason as onLoginUserButton); showing the username
    ' dialog auto-closes this one.
    MK_ClearSessionCookie()
    m.cookie = ""
    showLogin()
    showLoginUserDialog()
end sub

sub onServerClosed()
    m.serverChoice = -1
    m.serverDialog = invalid
end sub

' ------------------------------------------------------------ deep link ---

sub onDeepLink()
    id = m.top.deepLinkContentId
    if id = invalid or id = "" then return
    m.pendingDeepLink = id
    ' With a session the deep link plays immediately; otherwise it is kept
    ' and started once sign-in succeeds.
    if m.cookie <> "" and m.view <> "playing" and m.playingGuid = ""
        startPlayback(id)
    end if
end sub

' ---------------------------------------------------------------- keys ---

' Dialogs intercept every key except Home, so a key event reaching this
' handler always means no dialog is open. Key strings are case-sensitive:
' the OK key is "OK"; the asterisk key is "options" on current firmware and
' "info" on older firmware, so both spellings are accepted.
function onKeyEvent(key as string, press as boolean) as boolean
    print("MK-DBG: key=" + key + " press=" + press.toStr() + " view=" + m.view)
    if not press then return false
    if key = "options" or key = "info"
        if m.view = "categories" or m.view = "movies"
            showServerDialog()
            return true
        end if
        return false
    end if
    if key = "OK"
        if m.view = "login"
            ' A sign-in is already in flight (the silent re-login after
            ' "session expired"): a second OK must not pile a username
            ' dialog over the running task.
            if m.loginTask <> invalid and m.loginTask.state = "run" then return true
            showLoginUserDialog()
            return true
        end if
        return false
    end if
    if key = "back"
        if m.view = "movies"
            showCategories()
            return true
        end if
        if m.view = "playing"
            finishPlayback()
            return true
        end if
        ' Categories and login views exit the channel on Back (default).
    end if
    return false
end function
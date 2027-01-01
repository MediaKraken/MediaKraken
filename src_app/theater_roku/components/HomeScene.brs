' HomeScene: the single scene of the channel, with five view states:
' "login", "categories", "movies", "detail" and "playing". Roku guidance is
' one roSGScreen + one Scene with child view Groups (ifSGScreen has no
' closeScene, and multiple Scene instances leak), so sign-in is a view
' state here rather than a separate scene.
'
' Flow: no session cookie -> login view (username dialog, password dialog,
' LoginTask). With a cookie -> categories grid -> movie grid (CatalogTask)
' -> detail view (MovieDetailTask, like the web app's movie detail page)
' -> playback (ResumeTask position fetch + HlsStartTask + Video node, HLS;
' PositionTask reports progress so the next start resumes, and a playback
' that runs to its end marks the movie watched via WatchedTask). Any 401
' clears the cookie and returns to the login view.
sub init()
    ' Static category list mirroring theater_tizen's layout. Only "movie"
    ' has a server endpoint in v1; the other tiles explain themselves.
    ' `status` filters the movie listing by watch status ("" = everything,
    ' "unwatched"/"watched" filter on the user's status flag); every entry
    ' carries it so the field is always present.
    m.categories = [
        { title: "Movies",        slug: "movie",        icon: "cat-movie",     available: true,  status: "" }
        { title: "Unwatched",     slug: "movie",        icon: "cat-movie",     available: true,  status: "unwatched" }
        { title: "Watched",       slug: "movie",        icon: "cat-movie",     available: true,  status: "watched" }
        { title: "Music",         slug: "music",        icon: "cat-music",     available: false, status: "" }
        { title: "TV",            slug: "tv",           icon: "cat-tv",        available: false, status: "" }
        { title: "Sports",        slug: "sports",       icon: "cat-sports",    available: false, status: "" }
        { title: "Live TV",       slug: "livetv",       icon: "cat-livetv",    available: false, status: "" }
        { title: "Image Gallery", slug: "imagegallery", icon: "cat-photo",     available: false, status: "" }
        { title: "Games",         slug: "games",        icon: "cat-games",     available: false, status: "" }
        { title: "Books",         slug: "books",        icon: "cat-books",     available: false, status: "" }
        { title: "iRadio",        slug: "iradio",       icon: "cat-radio",     available: false, status: "" }
        { title: "Home Movies",   slug: "home_media",   icon: "cat-homemovie", available: false, status: "" }
        { title: "3D",            slug: "3D",           icon: "cat-3d",        available: false, status: "" }
        { title: "Internet",      slug: "internet",     icon: "cat-internet",  available: false, status: "" }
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
    m.detailGroup = m.top.findNode("detailGroup")
    m.detailBackdrop = m.top.findNode("detailBackdrop")
    m.detailPoster = m.top.findNode("detailPoster")
    m.detailTitle = m.top.findNode("detailTitle")
    m.detailMeta = m.top.findNode("detailMeta")
    m.detailTagline = m.top.findNode("detailTagline")
    m.detailSynopsis = m.top.findNode("detailSynopsis")
    m.detailCast = m.top.findNode("detailCast")
    m.detailPlay = m.top.findNode("detailPlay")
    m.detailStatus = m.top.findNode("detailStatus")
    m.playerGroup = m.top.findNode("playerGroup")
    m.player = m.top.findNode("player")
    m.playbackBusy = m.top.findNode("playbackBusy")
    m.playbackLabel = m.top.findNode("playbackLabel")
    m.chapterOverlay = m.top.findNode("chapterOverlay")
    m.chapterList = m.top.findNode("chapterList")
    m.chapterStatus = m.top.findNode("chapterStatus")

    m.categoriesGrid.content = buildCategoryContent()
    m.categoriesGrid.observeField("itemSelected", "onCategorySelected")
    m.moviesGrid.observeField("itemSelected", "onMovieSelected")
    ' Focus near the end of the loaded pages fetches the next one (see
    ' onMovieGridFocused): the listing is paginated server-side, and the
    ' grid only ever holds what has been walked so far.
    m.moviesGrid.observeField("itemFocused", "onMovieGridFocused")
    m.detailPlay.observeField("itemSelected", "onDetailPlay")
    m.player.observeField("state", "onPlayerState")
    m.chapterList.observeField("itemSelected", "onChapterSelected")

    m.view = ""
    m.cookie = MK_GetSessionCookie()
    m.currentCategory = invalid
    m.movieItems = []
    ' Catalog paging state (see loadCatalog/onCatalogResult): the next
    ' page's offset, whether the short last page has been reached, and the
    ' content node the pages append into.
    m.catalogOffset = 0
    m.catalogDone = true
    m.movieContent = invalid
    m.detailGuid = ""
    ' Set when showMovieDetail opens; marks the OK key press that opened the
    ' detail view so the scene's OK handler (see onKeyEvent) does not read
    ' that same press as "play" — the grid fires itemSelected before the key
    ' event bubbles up here, so the press reaches both. Consumed once by the
    ' OK handler (or reset by showMovies if it never bubbles).
    m.detailJustOpened = false
    m.playingGuid = ""
    m.pendingDeepLink = ""
    ' One error-retry per user-started playback (see onPlayerState): a
    ' mid-playback "no valid bitrate" is usually a transient segment
    ' fetch failure, and restarting the playback flow resumes from the
    ' last reported position.
    m.playbackRetried = false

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
    m.detailTask = invalid
    m.hlsStartTask = invalid
    m.hlsStopTask = invalid
    m.watchedTask = invalid
    m.resumeTask = invalid
    m.positionTask = invalid
    ' Resume state: the saved position fetched before playback starts and
    ' the seek it arms (applied by onPlayerState once the player plays).
    m.resumePosition = 0
    m.pendingSeekPosition = 0
    ' Positions at or below this are ignored on resume (a few seconds in
    ' is not worth seeking for).
    m.resumeMinSeconds = 30

    ' Chapter state (see the chapter section below): the markers fetched
    ' alongside the transcode start, whether the overlay is open, and the
    ' roTimespan a held * key starts (long-press detection).
    m.chaptersTask = invalid
    m.chapters = []
    m.chapterOverlayOpen = false
    m.chapterHoldStart = invalid
    ' A * press shorter than this skips to the next chapter; a longer hold
    ' opens the chapter overlay.
    m.chapterLongPressMs = 600
    ' Seeking to a chapter start lands on the segment boundary before it
    ' (the player's default seekMode picks the closest sync frame earlier
    ' than the requested time, and the HLS segments are 4 s), so a position
    ' within one segment of a chapter start still counts as being inside
    ' that chapter. Without the tolerance a repeated * would keep re-seeking
    ' to the chapter just reached.
    m.chapterBoundaryToleranceSecs = 5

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
    print("MK-DBG: channel build=coverage-buffer")
    print("MK-DBG: init done view=" + m.view + " cookie=" + (m.cookie <> "").toStr())
end sub

' ---------------------------------------------------------------- views ---

sub showLogin()
    m.view = "login"
    m.loginGroup.visible = true
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = false
    m.detailGroup.visible = false
    m.playerGroup.visible = false
    m.loginHint.text = "Sign in to " + MK_GetServerOrigin()
    m.loginStatus.text = "Press OK to sign in. Press * to change the server."
end sub

sub showCategories()
    m.view = "categories"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = true
    m.moviesGroup.visible = false
    m.detailGroup.visible = false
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
    m.detailGroup.visible = false
    m.playerGroup.visible = false
    ' Leaving the detail view: drop any unconsumed "just opened" marker so
    ' the next open starts clean.
    m.detailJustOpened = false
    if m.currentCategory <> invalid then m.movTitle.text = m.currentCategory.title
    m.moviesGrid.setFocus(true)
end sub

sub showPlaying()
    m.view = "playing"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = false
    m.detailGroup.visible = false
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
        ' Re-selecting the category already on screen with a loaded
        ' listing: keep the pages and the scroll position instead of
        ' dropping back to the first page. The status is part of the
        ' identity — "Movies" and "Unwatched" share the movie slug but
        ' are different listings.
        if m.currentCategory <> invalid and m.currentCategory.slug = entry.slug and m.currentCategory.status = entry.status and m.movieItems.Count() > 0
            showMovies()
            return
        end if
        m.currentCategory = entry
        m.movieItems = []
        m.catalogOffset = 0
        m.catalogDone = false
        m.movieContent = CreateObject("roSGNode", "ContentNode")
        m.moviesGrid.content = m.movieContent
        showMovies()
        loadCatalog()
    else
        showErrorDialog("Not available", entry.title + " is not available on Roku yet.", "dismiss")
    end if
end sub

' Titles per catalog page. The grid shows ten per screen; a page of sixty
' keeps every response small while leaving several screens of scroll before
' the next fetch is due. (A function, not a `const`: this firmware's
' BrightScript rejects module-level `const` declarations.)
function catalogPageSize() as integer
    return 60
end function

' Fetch the next page once focus is this many items from the end of what is
' loaded (roughly a screen and a half of margin for the round trip).
function catalogPrefetchMargin() as integer
    return 15
end function

sub loadCatalog()
    ' Ignore re-entry for the same category while a fetch is in flight. A
    ' fetch for a different category is superseded: its result is dropped by
    ' the category check in onCatalogResult (the running task keeps itself
    ' alive through its own thread, so replacing the reference is safe).
    ' The status is part of the fetch identity: "Movies" and "Unwatched"
    ' share the movie slug, so a slug-only check would mistake one
    ' listing's in-flight fetch for the other's.
    if m.catalogTask <> invalid and m.catalogTask.state = "run" and m.catalogTask.category = m.currentCategory.slug and m.catalogTask.status = m.currentCategory.status then return
    m.movStatus.text = "Loading titles..."
    task = CreateObject("roSGNode", "CatalogTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.category = m.currentCategory.slug
    task.status = m.currentCategory.status
    ' One page at a time: the first fetch starts at zero, later fetches
    ' (see onMovieGridFocused) continue after everything loaded so far.
    task.offset = m.catalogOffset
    task.limit = catalogPageSize()
    task.observeField("result", "onCatalogResult")
    m.catalogTask = task
    task.control = "RUN"
end sub

' Focus moved within the movie grid: near the end of the loaded pages and
' more pages may exist, fetch the next one. Appends rather than replaces,
' so focus and the already-loaded posters never move under the user.
sub onMovieGridFocused()
    if m.catalogDone or m.catalogTask <> invalid then return
    loaded = m.movieItems.Count()
    if loaded = 0 then return
    index = m.moviesGrid.itemFocused
    if index < 0 or index < loaded - catalogPrefetchMargin() then return
    loadCatalog()
end sub

sub onCatalogResult()
    task = m.catalogTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    ' Drop results of a fetch the user has navigated away from (the status
    ' is part of the identity — see loadCatalog).
    if m.currentCategory = invalid or result.category <> m.currentCategory.slug or result.status <> m.currentCategory.status then return
    m.catalogTask = invalid

    if not result.ok
        if result.code = 401 or result.code = 403
            showErrorDialog("Sign-in required", "Your session has expired. Please sign in again.", "relogin")
        else
            showErrorDialog("Could not load titles", result.detail, "dismiss")
        end if
        return
    end if

    ' First page replaces the listing; a later page appends to the content
    ' node already on screen, so focus and loaded posters never move.
    appending = result.DoesExist("offset") and result.offset > 0
    if appending
        if m.movieContent = invalid
            m.movieContent = CreateObject("roSGNode", "ContentNode")
            m.moviesGrid.content = m.movieContent
        end if
    else
        m.movieItems = []
        m.movieContent = CreateObject("roSGNode", "ContentNode")
        m.moviesGrid.content = m.movieContent
    end if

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

            node = m.movieContent.createChild("ContentNode")
            node.title = title
            node.shortDescriptionLine1 = title
            node.shortDescriptionLine2 = subtitle
            node.HDPosterUrl = MK_GetServerOrigin() + poster
            m.movieItems.push({ guid: guid, title: title })
        end if
    end for

    ' Page bookkeeping: advance past everything received (the first page
    ' starts the walk at zero), and stop once a page comes back short —
    ' the server's end-of-listing signal.
    received = 0
    if type(result.items) = "roArray" then received = result.items.Count()
    m.catalogOffset = m.catalogOffset + received
    if received < catalogPageSize() then m.catalogDone = true

    count = m.movieItems.Count()
    noun = "titles"
    if count = 1 then noun = "title"
    more = ""
    if not m.catalogDone then more = "    (scroll for more)"
    m.movStatus.text = count.toStr() + " " + noun + more + "    OK: details    Back: categories"
end sub

' --------------------------------------------------------------- detail ---

' OK on a grid title opens the detail view (like the web app's movie detail
' page) instead of starting playback right away; playback starts from the
' detail view's Play button (onDetailPlay).
sub showMovieDetail(guid as string)
    m.detailGuid = guid
    ' Marks this open so the OK press that triggered it (still bubbling up
    ' to onKeyEvent — the grid's itemSelected ran before it got here) is
    ' consumed there instead of starting playback immediately.
    m.detailJustOpened = true
    m.view = "detail"
    m.loginGroup.visible = false
    m.categoriesGroup.visible = false
    m.moviesGroup.visible = false
    m.detailGroup.visible = true
    m.playerGroup.visible = false
    ' Reset the fields so a previous title's data never shows while this
    ' one loads; the poster falls back to the placeholder icon until the
    ' detail document arrives.
    m.detailTitle.text = ""
    m.detailMeta.text = ""
    m.detailTagline.text = ""
    m.detailTagline.visible = false
    m.detailSynopsis.text = ""
    m.detailCast.text = ""
    m.detailBackdrop.visible = false
    ' Poster nodes take the image URL in "uri" — HDPosterUrl is a ContentNode
    ' field (the grids use it) and does not exist on roPoster (the firmware
    ' warns "nonexistent field" and the image never loads).
    m.detailPoster.uri = MK_GetServerOrigin() + "/static/image/Movie-icon.png"
    m.detailStatus.text = "Loading details..."
    ' Keep focus on the scene so onKeyEvent sees every key: the Play button
    ' swallows the OK keydown without firing itemSelected on current
    ' firmware, while the scene-level OK handler (see onKeyEvent) is the
    ' same pattern the login view uses successfully. The button stays a
    ' visual cue; its itemSelected observer remains as a secondary path.
    m.top.setFocus(true)
    runDetailTask(guid)
end sub

sub runDetailTask(guid as string)
    ' Ignore re-entry for the same title while a fetch is in flight. A fetch
    ' for another title is superseded: its result is dropped by the guid
    ' check in onDetailResult (the running task keeps itself alive through
    ' its own thread, so replacing the reference is safe).
    if m.detailTask <> invalid and m.detailTask.state = "run" and m.detailTask.mediaGuid = guid then return
    task = CreateObject("roSGNode", "MovieDetailTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onDetailResult")
    m.detailTask = task
    task.control = "RUN"
end sub

sub onDetailResult()
    task = m.detailTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    ' Drop results of a fetch the user has navigated away from (or that a
    ' newer fetch superseded).
    if m.view <> "detail" or result.guid <> m.detailGuid then return
    m.detailTask = invalid
    ' Diagnostics (telnet 8085): the exact fetch outcome and, below, the
    ' image URLs the detail document produced — a 404 here means the
    ' mkwebapp detail endpoint is not deployed, an ok=false with 500 means
    ' the detail query failed for this title.
    print("MK-DBG: detail result ok=" + result.ok.toStr() + " code=" + result.code.toStr() + " detail=" + result.detail)

    if not result.ok
        if result.code = 401 or result.code = 403
            showErrorDialog("Sign-in required", "Your session has expired. Please sign in again.", "relogin")
        else
            showErrorDialog("Could not load details", result.detail, "dismiss")
        end if
        ' Keep the view usable after the dialog: Back still works, and OK
        ' still plays (the guid came from the grid, not the fetch).
        m.detailStatus.text = "OK: play    Back: movies"
        return
    end if

    movie = result.movie
    title = ""
    if movie.DoesExist("title") and type(movie.title) = "roString" then title = movie.title
    m.detailTitle.text = title

    ' Meta line: year, runtime, rating and genres, joined with separators.
    parts = []
    if movie.DoesExist("year") and type(movie.year) = "roString" and movie.year <> "" then parts.push(movie.year)
    if movie.DoesExist("runtime") and type(movie.runtime) <> "roInvalid" and movie.runtime > 0 then parts.push(movie.runtime.toStr() + " min")
    if movie.DoesExist("rating") and movie.rating <> invalid then parts.push("Rating " + movie.rating.toStr())
    if movie.DoesExist("genres") and type(movie.genres) = "roArray" and movie.genres.Count() > 0 then
        genreNames = []
        for each genre in movie.genres
            if type(genre) = "roString" and genre <> "" then genreNames.push(genre)
        end for
        if genreNames.Count() > 0 then parts.push(genreNames.join(", "))
    end if
    m.detailMeta.text = parts.join("   |   ")

    tagline = ""
    if movie.DoesExist("tagline") and type(movie.tagline) = "roString" then tagline = movie.tagline
    m.detailTagline.text = tagline
    m.detailTagline.visible = tagline <> ""

    plot = ""
    if movie.DoesExist("plot") and type(movie.plot) = "roString" then plot = movie.plot
    m.detailSynopsis.text = plot

    castNames = []
    if movie.DoesExist("cast") and type(movie.cast) = "roArray" then
        for each member in movie.cast
            if type(member) = "roAssociativeArray" and member.DoesExist("name") and type(member.name) = "roString" and member.name <> "" then
                castNames.push(member.name)
            end if
        end for
    end if
    if castNames.Count() > 0 then m.detailCast.text = "Cast: " + castNames.join(", ")

    ' "uri", not HDPosterUrl: HDPosterUrl is a ContentNode field and does
    ' not exist on roPoster (setting it warns and the image never loads).
    posterUrl = ""
    if movie.DoesExist("poster") and type(movie.poster) = "roString" and movie.poster <> "" then
        posterUrl = MK_GetServerOrigin() + movie.poster
        m.detailPoster.uri = posterUrl
    end if
    backdropUrl = ""
    if movie.DoesExist("backdrop") and type(movie.backdrop) = "roString" and movie.backdrop <> "" then
        backdropUrl = MK_GetServerOrigin() + movie.backdrop
        m.detailBackdrop.uri = backdropUrl
        m.detailBackdrop.visible = true
    end if
    ' Diagnostics (telnet 8085): empty strings mean the document carried no
    ' image for this title (the poster stays on the placeholder icon and
    ' the backdrop stays hidden).
    print("MK-DBG: detail images poster=" + posterUrl + " backdrop=" + backdropUrl)

    m.detailStatus.text = "OK: play    Back: movies"
end sub

sub onDetailPlay()
    print("MK-DBG: detail play guid=" + m.detailGuid)
    if m.detailGuid = "" then return
    startPlayback(m.detailGuid)
end sub

' ------------------------------------------------------------- playback ---

sub onMovieSelected()
    ' Hiding a group does not clear the focus its nodes hold: the hidden
    ' movie grid keeps focus behind the detail view, and PosterGrid fires
    ' itemSelected for OK presses there too (without consuming the key —
    ' the same press also bubbles up to the scene's onKeyEvent). Route
    ' those presses to playback instead of re-opening the detail view for
    ' whatever title the grid happens to highlight (D-pad presses move that
    ' hidden highlight, which is how "play" used to jump to a different
    ' movie). Whichever of the two OK paths runs first moves the view to
    ' "playing" before the other sees the press, so playback starts exactly
    ' once.
    if m.view = "detail"
        onDetailPlay()
        return
    end if
    if m.view <> "movies" then return
    index = m.moviesGrid.itemSelected
    if index < 0 or index >= m.movieItems.Count() then return
    entry = m.movieItems[index]
    if entry.guid = "" then return
    showMovieDetail(entry.guid)
end sub

sub startPlayback(guid as string)
    ' A user-started playback re-arms the one-shot error retry (see
    ' onPlayerState): the next title gets its retry back.
    m.playbackRetried = false
    beginPlayback(guid)
end sub

' Re-entry into the playback flow after a mid-playback player error:
' keeps the retry budget spent, so a title that fails again right after
' the retry lands on the error dialog instead of looping.
sub retryPlayback(guid as string)
    m.playbackRetried = true
    beginPlayback(guid)
end sub

sub beginPlayback(guid as string)
    m.playingGuid = guid
    m.resumePosition = 0
    m.pendingSeekPosition = 0
    ' Chapter state resets with the playback: the new title's markers
    ' replace the old ones when ChaptersTask answers (see the chapter
    ' section below).
    resetChapterState()
    showPlaying()
    ' Fetch the saved resume position first (best effort, short timeout):
    ' the transcode start follows in onResumeResult so the player can seek
    ' to the saved position before the first frames.
    runResumeTask(guid)
end sub

sub runResumeTask(guid as string)
    task = CreateObject("roSGNode", "ResumeTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onResumeResult")
    m.resumeTask = task
    task.control = "RUN"
end sub

sub onResumeResult()
    task = m.resumeTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    ' Drop a stale result: the user left playback while the fetch ran, or
    ' a newer playback superseded this one.
    if m.playingGuid = "" or result.guid <> m.playingGuid then return
    m.resumeTask = invalid
    ' Diagnostics (telnet 8085): this result gates the transcode start — if
    ' it never prints, the position fetch never answered and playback is
    ' stuck on the start-up overlay.
    print("MK-DBG: resume result ok=" + result.ok.toStr() + " position=" + result.position.toStr() + " code=" + result.code.toStr() + " detail=" + result.detail)
    if result.ok and result.position > m.resumeMinSeconds
        m.resumePosition = result.position
    end if
    startHlsPlayback(m.playingGuid)
end sub

sub startHlsPlayback(guid as string)
    task = CreateObject("roSGNode", "HlsStartTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    ' The readiness wait also covers this position (see the task): a
    ' respawned transcode starts from zero and the seek must not be armed
    ' until the playlist actually reaches it.
    task.resumePosition = m.resumePosition
    task.observeField("result", "onHlsStartResult")
    m.hlsStartTask = task
    task.control = "RUN"
    ' Fetch the chapter markers alongside the transcode start: the * key
    ' must not wait on the network mid-playback, and a title without
    ' chapters simply leaves the list empty (see the chapter section).
    runChaptersTask(guid)
end sub

sub runPositionTask(guid as string)
    task = CreateObject("roSGNode", "PositionTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.player = m.player
    task.intervalMs = 15000
    task.observeField("result", "onPositionResult")
    m.positionTask = task
    task.control = "RUN"
end sub

sub onPositionResult()
    ' Best effort: the result is not actionable; dropping the reference lets
    ' the task node be released.
    m.positionTask = invalid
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
        ' Arm the resume seek: onPlayerState applies it once the player
        ' actually reaches "playing" (seeking before the first frames is
        ' unreliable on HLS). Only when the playlist covers the saved
        ' position: a respawned transcode restarted from zero, and a seek
        ' past the write frontier fails on the player — starting from the
        ' beginning at least keeps playback running.
        if m.resumePosition > 0
            if m.resumePosition <= result.coveredSeconds
                m.pendingSeekPosition = m.resumePosition
            else
                print("MK-DBG: resume " + m.resumePosition.toStr() + "s not covered by the playlist yet; starting from the beginning")
            end if
        end if
        m.player.content = node
        m.player.control = "play"
        m.player.setFocus(true)
        ' Start the position reporter only once the player has content and
        ' control: spawned earlier it exits on the pre-playback state — and
        ' on the retry path on the previous attempt's "error" — silently
        ' losing this session's resume points. A task orphaned by a
        ' back-to-back playback still dies on the stop/error transition
        ' (PositionTask re-checks every second).
        runPositionTask(m.playingGuid)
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
    ' A terminal event from the PREVIOUS content can arrive while the
    ' current attempt is still arming — its start tasks are in flight and
    ' no content is set yet (an error→finished lifecycle tail, or the old
    ' playlist fully consumed). A legitimate finish/error only happens
    ' during playback, when no start task runs, so terminal states during
    ' the armed window belong to the old content: ignoring them is what
    ' lets the one-shot auto-retry survive. Without this the retry's
    ' stale "finished" ran markWatched (false watched flag) and
    ' finishPlayback, clearing playingGuid before the retry's ResumeTask
    ' result arrived — the "retrying playback" print with no follow-up,
    ' and every retry died silently.
    if (state = "finished" or state = "error") and (m.resumeTask <> invalid or m.hlsStartTask <> invalid)
        print("MK-DBG: ignoring stale player state " + state + " (playback arming)")
        return
    end if
    if state = "playing" and m.pendingSeekPosition > 0
        ' Resume: jump to the saved position now that the player plays.
        print("MK-DBG: resume seek to " + m.pendingSeekPosition.toStr())
        m.player.seek = m.pendingSeekPosition
        m.pendingSeekPosition = 0
    end if
    if state = "finished"
        ' The stream ran to its end: mark the movie watched for this user
        ' (fire-and-forget, like the transcode stop). Manual Back and error
        ' exits go through finishPlayback without marking.
        markWatched(m.playingGuid)
        finishPlayback()
    else if state = "error"
        code = m.player.errorCode
        msg = m.player.errorMsg
        if msg = invalid or msg = "" then msg = "The video could not be played (error " + code.toStr() + ")."
        ' The exact player failure the on-screen dialog shows: without
        ' this the debug console cannot tell a manifest rejection from a
        ' starvation timeout (the no-bitrates hunt).
        print("MK-DBG: player error code=" + code.toStr() + " msg=" + msg)
        ' The demuxer's own account: errorStr carries the failing category
        ' and HTTP code, errorInfo.dbgmsg the last error per level (a
        ' lasterror:404/401/5xx there pinpoints a segment/playlist fetch
        ' failure vs a decode failure — the -3/-5 codes alone are generic).
        errorStr = m.player.errorStr
        errorInfo = m.player.errorInfo
        if errorStr <> invalid and errorStr <> ""
            print("MK-DBG: player errorStr=" + errorStr)
        end if
        if type(errorInfo) = "roAssociativeArray"
            dbg = errorInfo.dbgmsg
            if dbg <> invalid and dbg <> "" then print("MK-DBG: player errorInfo dbgmsg=" + dbg)
        end if
        if m.playingGuid <> "" and m.playbackRetried = false
            ' One automatic retry per playback: a mid-playback "no valid
            ' bitrates" is usually a transient segment stall (the server's
            ' grace window covers the write frontier, but a longer encoder
            ' hiccup or a dead session still starves the player). The
            ' restart re-fetches the resume position — PositionTask
            ' reported every 15 s, so playback picks up within seconds of
            ' where it failed — and hls/start respawns a stale session.
            ' A title that fails again after the retry shows the dialog.
            print("MK-DBG: retrying playback once after player error")
            retryPlayback(m.playingGuid)
            return
        end if
        finishPlayback()
        showErrorDialog("Playback error", msg, "back-to-movies")
    end if
end sub

sub finishPlayback()
    guid = m.playingGuid
    if guid = "" then return
    m.playingGuid = ""
    m.player.control = "stop"
    ' Chapter state goes with the playback (startPlayback resets it for the
    ' next one; this keeps the overlay from lingering over the movie list).
    resetChapterState()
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

' Fire-and-forget "mark watched" call for a movie whose playback ran to its
' end (the channel's 100%-viewed rule). Best effort like the transcode stop:
' a failed call only leaves the watched flag unset.
sub markWatched(guid as string)
    if guid = "" then return
    task = CreateObject("roSGNode", "WatchedTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onWatchedResult")
    m.watchedTask = task
    task.control = "RUN"
end sub

sub onWatchedResult()
    ' Best effort: the result is not actionable; dropping the reference lets
    ' the task node be released.
    m.watchedTask = invalid
end sub

' ------------------------------------------------------------- chapters ---

' The * (options/info) key during playback: a short press skips to the next
' chapter; a hold opens the chapter overlay (which also covers jumping to
' the previous chapter). The action runs on key release so the hold duration
' can tell the two apart; a key-repeat event (press=true again while held)
' must not restart the hold clock. The scene's onKeyEvent routes here before
' its key-up filter, because a long press must observe the release.

function onChapterKey(press as boolean) as boolean
    if m.chapterOverlayOpen
        ' Any release closes the overlay (tap or hold); the hold clock is
        ' not running while it is open.
        if press then return true
        closeChapterOverlay()
        return true
    end if
    if press
        if m.chapterHoldStart = invalid then m.chapterHoldStart = CreateObject("roTimespan")
        return true
    end if
    heldMs = 0
    if m.chapterHoldStart <> invalid then heldMs = m.chapterHoldStart.TotalMilliseconds()
    m.chapterHoldStart = invalid
    if heldMs < m.chapterLongPressMs
        seekNextChapter()
    else
        openChapterOverlay()
    end if
    return true
end function

sub runChaptersTask(guid as string)
    task = CreateObject("roSGNode", "ChaptersTask")
    task.serverUrl = MK_GetServerUrl()
    task.cookie = m.cookie
    task.mediaGuid = guid
    task.observeField("result", "onChaptersResult")
    m.chaptersTask = task
    task.control = "RUN"
end sub

sub onChaptersResult()
    task = m.chaptersTask
    if task = invalid then return
    result = task.result
    if result = invalid then return
    ' Drop a stale result: the user left playback while the fetch ran, or a
    ' newer playback superseded this one.
    if m.playingGuid = "" or result.guid <> m.playingGuid then return
    m.chaptersTask = invalid
    ' Diagnostics (telnet 8085): a count of 0 with ok=true means the media
    ' has no chapter markers; ok=false with the code pinpoints the failure.
    print("MK-DBG: chapters result ok=" + result.ok.toStr() + " count=" + result.chapters.Count().toStr() + " code=" + result.code.toStr() + " detail=" + result.detail)
    m.chapters = result.chapters
    ' A long press before the fetch finished opened the overlay on a loading
    ' list: refresh it now that the markers arrived.
    if m.chapterOverlayOpen then populateChapterOverlay()
end sub

' Index of the chapter playing at the given position: the last chapter whose
' start is at or before the position (within the boundary tolerance, see
' m.chapterBoundaryToleranceSecs), or -1 when the position precedes every
' chapter start. The markers arrive sorted by start time, so the scan stops
' at the first later chapter.
function chapterIndexAt(position as float) as integer
    current = -1
    for i = 0 to m.chapters.Count() - 1
        if m.chapters[i].position <= position + m.chapterBoundaryToleranceSecs
            current = i
        else
            exit for
        end if
    end for
    return current
end function

' Skip to the next chapter from the current position. Before the first
' chapter's start the first chapter is the target; on the last chapter
' nothing happens (the stream runs to its end and marks the movie watched).
sub seekNextChapter()
    if m.chapters.Count() = 0 then return
    position = m.player.position
    if position = invalid then return
    current = chapterIndexAt(position)
    nextIndex = current + 1
    if current < 0 then nextIndex = 0
    if nextIndex >= m.chapters.Count() then return
    target = m.chapters[nextIndex]
    print("MK-DBG: chapter next index=" + current.toStr() + " -> " + nextIndex.toStr() + " seek=" + target.position.toStr())
    m.player.seek = target.position
end sub

' Skip to the previous chapter from the current position. Inside the first
' chapter (or before every chapter start) there is nothing behind, so the
' press does nothing — the mirror of seekNextChapter's last-chapter no-op.
sub seekPrevChapter()
    if m.chapters.Count() = 0 then return
    position = m.player.position
    if position = invalid then return
    current = chapterIndexAt(position)
    if current <= 0 then return
    target = m.chapters[current - 1]
    print("MK-DBG: chapter prev index=" + current.toStr() + " -> " + (current - 1).toStr() + " seek=" + target.position.toStr())
    m.player.seek = target.position
end sub

sub openChapterOverlay()
    ' No markers at all (media without chapters, or the fetch failed and
    ' is not running): say so instead of showing an empty list. While the
    ' fetch is still running the overlay opens on a loading list and
    ' onChaptersResult refreshes it.
    if m.chapters.Count() = 0 and (m.chaptersTask = invalid or m.chaptersTask.state <> "run")
        showErrorDialog("No chapters", "This title has no chapter markers.", "dismiss")
        return
    end if
    m.chapterOverlayOpen = true
    populateChapterOverlay()
    m.chapterOverlay.visible = true
    ' The list takes focus so Up/Down/OK work on it; Back and * are not
    ' consumed by the list and keep bubbling to the scene's onKeyEvent.
    m.chapterList.setFocus(true)
end sub

sub populateChapterOverlay()
    content = CreateObject("roSGNode", "ContentNode")
    position = m.player.position
    currentIndex = -1
    if position <> invalid then currentIndex = chapterIndexAt(position)
    for i = 0 to m.chapters.Count() - 1
        chapter = m.chapters[i]
        node = content.createChild("ContentNode")
        ' The playing chapter is marked so the list shows where playback
        ' stands; untitled chapters fall back to their number.
        marker = ""
        if i = currentIndex then marker = "> "
        title = ""
        if type(chapter.title) = "roString" or type(chapter.title) = "String" then title = chapter.title
        if title = "" then title = "Chapter " + (i + 1).toStr()
        node.title = marker + formatChapterTime(chapter.position) + "   " + truncateChapterTitle(title)
    end for
    m.chapterList.content = content
    if m.chapters.Count() = 0
        ' Only "Loading" while a fetch is still in flight: onChaptersResult
        ' clears the task reference before refreshing, so a finished fetch
        ' with no markers lands on the "No chapters" text.
        if m.chaptersTask <> invalid and m.chaptersTask.state = "run"
            m.chapterStatus.text = "Loading chapters..."
        else
            m.chapterStatus.text = "No chapters"
        end if
    else
        m.chapterStatus.text = m.chapters.Count().toStr() + " chapters"
    end if
end sub

sub closeChapterOverlay()
    resetChapterState()
    ' Back on the Video node: * must keep reaching the scene's onKeyEvent
    ' (chapter skip) and Back must keep bubbling to stop playback.
    m.player.setFocus(true)
end sub

' Clear the chapter state without touching focus: the view transitions
' (showPlaying / showMovies) place focus themselves.
sub resetChapterState()
    m.chapters = []
    m.chapterOverlayOpen = false
    m.chapterHoldStart = invalid
    m.chapterOverlay.visible = false
end sub

' OK on a chapter row: jump there and close the overlay.
sub onChapterSelected()
    index = m.chapterList.itemSelected
    if index < 0 or index >= m.chapters.Count() then return
    target = m.chapters[index]
    print("MK-DBG: chapter jump index=" + index.toStr() + " seek=" + target.position.toStr())
    m.player.seek = target.position
    closeChapterOverlay()
end sub

' "h:mm:ss" (or "mm:ss" under an hour) for a chapter's start time.
function formatChapterTime(seconds as float) as string
    total = Int(seconds)
    if total < 0 then total = 0
    hours = Int(total / 3600)
    minutes = Int((total - hours * 3600) / 60)
    secs = total - hours * 3600 - minutes * 60
    if hours > 0
        return hours.toStr() + ":" + pad2(minutes) + ":" + pad2(secs)
    end if
    return pad2(minutes) + ":" + pad2(secs)
end function

function pad2(value as integer) as string
    text = value.toStr()
    if text.Len() < 2 then text = "0" + text
    return text
end function

' Chapter titles run long enough to overflow the row: cap them so every
' row stays on one line.
function truncateChapterTitle(title as string) as string
    if title.Len() <= 55 then return title
    return title.Left(54) + "..."
end function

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
    ' A dismissed dialog can leave focus stranded; put it back where the
    ' view needs it: on the scene for the detail view's OK handler (see
    ' onKeyEvent), on the Video node during playback so * keeps skipping
    ' chapters and Back keeps stopping playback.
    if m.view = "detail" then
        m.top.setFocus(true)
    else if m.view = "playing"
        m.player.setFocus(true)
    end if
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
    ' Chapter keys during playback: handled before the key-up filter below,
    ' because a long press must observe the release (press=false) to tell
    ' "next chapter" from "open the chapter overlay" (see onChapterKey).
    if (key = "options" or key = "info") and m.view = "playing"
        return onChapterKey(press)
    end if
    if m.view = "playing"
        ' Left/right skip chapters (right mirrors the * key's short press;
        ' left is the way back). The Video node does not consume the arrow
        ' keys, so they bubble here — press-only, no hold semantics.
        if key = "left"
            seekPrevChapter()
            return true
        end if
        if key = "right"
            seekNextChapter()
            return true
        end if
    end if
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
        if m.view = "detail"
            ' Primary play path: the detail view keeps focus on the scene
            ' (the Play button swallows the OK keydown without firing
            ' itemSelected on current firmware), so this handler sees every
            ' OK press. The grid's itemSelected (which opened this view)
            ' runs before this key event bubbles up here, so the press that
            ' opened the detail view would otherwise be read as "play" and
            ' the page would never be seen: consume that first press, every
            ' later OK plays. The button's itemSelected observer remains as
            ' a secondary path on firmware that fires it — a press the
            ' button consumes never reaches this handler, so playback
            ' starts exactly once either way.
            if m.detailJustOpened
                m.detailJustOpened = false
                return false
            end if
            onDetailPlay()
            return true
        end if
        return false
    end if
    if key = "back"
        if m.view = "detail"
            showMovies()
            return true
        end if
        if m.view = "movies"
            showCategories()
            return true
        end if
        if m.view = "playing"
            ' Close the chapter overlay first; only a Back with no overlay
            ' open stops the playback.
            if m.chapterOverlayOpen
                closeChapterOverlay()
                return true
            end if
            finishPlayback()
            return true
        end if
        ' Categories and login views exit the channel on Back (default).
    end if
    return false
end function
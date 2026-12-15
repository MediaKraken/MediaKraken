// Chapter navigation for the web playback page
// (templates/bss_user/playback/bss_user_playback_video.html).
//
// Both player modes mount the same toolbar (templates/partials/chapter_nav.html)
// and share this module: it fetches the media file's chapter markers, keeps
// the "Chapter n of m" status and the button disabled states in sync with
// playback, and seeks on button press or the "[" / "]" keys.
//
// Chapter data comes from GET /api/catalog/movie/{guid}/chapters — the same
// endpoint the Roku channel uses — which serves the scanner's ffprobe chapter
// markers as { position: <seconds>, title } in ascending order. Media without
// chapters answer an empty list; the toolbar then says so and the buttons stay
// disabled. Playback never depends on the fetch (best effort, like the Roku
// channel's ChaptersTask).

// A position within one segment of a chapter start still counts as being
// inside that chapter: a seek lands on the segment boundary before the
// requested point (the transcode's HLS segments are 4 s and the player seeks
// to the closest sync frame earlier than the target), so without the
// tolerance a repeated "next" would keep re-seeking to the chapter just
// reached. Mirrors theater_roku's chapterBoundaryToleranceSecs.
export const CHAPTER_BOUNDARY_TOLERANCE_SECS = 5;

// "Previous" restarts the current chapter when the user is meaningfully into
// it; within this window it goes to the previous chapter instead.
export const CHAPTER_RESTART_SECS = 3;

// The chapter markers of one media guid, ascending by position; [] on any
// failure.
export async function fetchChapters(mediaGuid) {
    try {
        const response = await fetch(`/api/catalog/movie/${mediaGuid}/chapters`, { cache: 'no-store' });
        if (!response.ok) return [];
        const payload = await response.json();
        if (!payload || !Array.isArray(payload.chapters)) return [];
        return payload.chapters
            .filter((chapter) => chapter
                && Number.isFinite(Number(chapter.position))
                && Number(chapter.position) >= 0)
            .map((chapter) => ({
                position: Number(chapter.position),
                title: typeof chapter.title === 'string' ? chapter.title : '',
            }));
    } catch {
        return [];
    }
}

// Index of the chapter playing at the given position: the last chapter whose
// start is at or before the position (within the boundary tolerance), or -1
// when the position precedes every chapter start. The markers are ascending,
// so the scan stops at the first later chapter.
export function chapterIndexAt(chapters, position) {
    let current = -1;
    for (let index = 0; index < chapters.length; index += 1) {
        if (chapters[index].position <= position + CHAPTER_BOUNDARY_TOLERANCE_SECS) {
            current = index;
        } else {
            break;
        }
    }
    return current;
}

// Target index for "next chapter", or null on the last chapter.
export function nextChapterIndex(chapters, position) {
    if (chapters.length === 0) return null;
    const current = chapterIndexAt(chapters, position);
    const target = current < 0 ? 0 : current + 1;
    return target < chapters.length ? target : null;
}

// Target index for "previous chapter": restart the current chapter when
// meaningfully into it, otherwise the chapter before it; null when there is
// nothing before the position.
export function prevChapterIndex(chapters, position) {
    if (chapters.length === 0) return null;
    const current = chapterIndexAt(chapters, position);
    if (current < 0) return null;
    if (position - chapters[current].position > CHAPTER_RESTART_SECS) return current;
    return current > 0 ? current - 1 : null;
}

// The media element to seek. Direct mode wraps a native <video> in light DOM;
// the hls mode's <hlsjs-video> custom element keeps its <video> in a shadow
// root and proxies currentTime (get and set) plus the media events on the
// element itself, so the fallback is the element.
function getMediaElement() {
    const player = document.getElementById('video_player');
    if (!player) return null;
    return player.querySelector('video') ?? player;
}

function mountChapterNav(container) {
    const mediaGuid = container.dataset.mediaGuid;
    if (!mediaGuid) return;
    const prevButton = container.querySelector('[data-chapter-prev]');
    const nextButton = container.querySelector('[data-chapter-next]');
    const statusLabel = container.querySelector('[data-chapter-status]');

    let chapters = [];
    let loaded = false;
    // Cached DOM values: the refresh below runs on every timeupdate and only
    // writes when something actually changed.
    let lastStatus = '';
    let lastPrevDisabled = null;
    let lastNextDisabled = null;

    const refresh = () => {
        const media = getMediaElement();
        const position = media ? Number(media.currentTime) || 0 : 0;

        let status;
        if (!loaded) {
            status = 'Loading chapters…';
        } else if (chapters.length === 0) {
            status = 'No chapter markers';
        } else {
            const index = chapterIndexAt(chapters, position);
            const shown = index >= 0 ? index : 0;
            status = `Chapter ${shown + 1} of ${chapters.length}`;
            if (index >= 0 && chapters[index].title) status += ` — ${chapters[index].title}`;
        }
        if (status !== lastStatus) {
            lastStatus = status;
            statusLabel.textContent = status;
        }

        const nextDisabled = nextChapterIndex(chapters, position) === null;
        if (nextDisabled !== lastNextDisabled) {
            lastNextDisabled = nextDisabled;
            nextButton.disabled = nextDisabled;
        }
        const prevDisabled = prevChapterIndex(chapters, position) === null;
        if (prevDisabled !== lastPrevDisabled) {
            lastPrevDisabled = prevDisabled;
            prevButton.disabled = prevDisabled;
        }
    };

    const skip = (direction) => {
        if (!loaded || chapters.length === 0) return;
        const media = getMediaElement();
        if (!media) return;
        const position = Number(media.currentTime) || 0;
        const target = direction === 'next'
            ? nextChapterIndex(chapters, position)
            : prevChapterIndex(chapters, position);
        if (target === null) return;
        media.currentTime = chapters[target].position;
        // currentTime is updated by the assignment; refresh the status now
        // instead of waiting for the next timeupdate (which may not come
        // until playback resumes after a paused seek).
        refresh();
    };

    prevButton.addEventListener('click', () => skip('prev'));
    nextButton.addEventListener('click', () => skip('next'));

    const media = getMediaElement();
    if (media) {
        // The status and the disabled states follow playback; timeupdate
        // fires several times per second and refresh() only writes on change.
        // 'seeked' covers scrubbing while paused.
        media.addEventListener('timeupdate', refresh);
        media.addEventListener('seeked', refresh);
    }

    // "[" / "]" skip chapters, matching the toolbar buttons. Ignored while a
    // text input has focus or a modifier is held (browser shortcuts win).
    document.addEventListener('keydown', (event) => {
        if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
        const target = event.target;
        if (target instanceof HTMLElement
            && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))) {
            return;
        }
        if (event.key === '[') {
            event.preventDefault();
            skip('prev');
        } else if (event.key === ']') {
            event.preventDefault();
            skip('next');
        }
    });

    fetchChapters(mediaGuid).then((markers) => {
        chapters = markers;
        loaded = true;
        refresh();
    });
}

function mountChapterNavs() {
    for (const container of document.querySelectorAll('[data-chapter-nav]')) {
        mountChapterNav(container);
    }
}

if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', mountChapterNavs);
} else {
    mountChapterNavs();
}
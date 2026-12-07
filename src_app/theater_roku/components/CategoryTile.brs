' CategoryTile: grid tile with the category icon (a square 320x320 PNG from
' pkg:/images, re-cropped from the Tizen client's icons) above a caption.
sub init()
    m.caption = m.top.findNode("caption")
    m.tileImage = m.top.findNode("tileImage")
end sub

sub onContentChanged()
    content = m.top.itemContent
    if content = invalid then return
    m.caption.text = content.title
    if content.HDPosterUrl <> invalid and content.HDPosterUrl <> ""
        m.tileImage.uri = content.HDPosterUrl
    end if
end sub
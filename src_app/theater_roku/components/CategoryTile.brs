' CategoryTile: label-only grid tile. The channel ships no category icon
' assets, so the tile is a plain caption on a rounded-looking panel.
sub init()
    m.caption = m.top.findNode("caption")
end sub

sub onContentChanged()
    content = m.top.itemContent
    if content = invalid then return
    m.caption.text = content.title
end sub
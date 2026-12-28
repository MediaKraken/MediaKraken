mkdownload

mkmetadata
    when an image is downloaded, should make a copy for roku display in same directory

mkhardwarescanner

mkwebaxum
    [x] in metadata pages - list/detail page.....don't have the mismatch button there...cant not match itself - it's only valid on media pages
    [x] pagination numbers should be formatted per internationalization
    [x] metadata list.....shows unavailable....even though media exists for it
    [x] person as seen in......should split by movies and tv shows, movies first
    [x] admin dashboard - scale top columns 2 and 3 to use more of the page space
    [x] logging page no longer responds....I'm guessing loki filled up, make a cron to purge everything older than 7 days
    [x] admin dashboard - can the last IP of a user be listed after session expires

mkircodes

mk_lib_ir
    convert the ir codes that are retrieved via mkircodes into usable format for sending with a pi/ir

theater_controller_pi

theater_roku
    till can take several starts for real playback to stay running

one time app, to make roku scaled images for ALL images that have been downlaoded

********** don't do below this line**********
determine how/when to regen any materialized views

show search_path

done
ALTER DATABASE mkdatabase SET search_path TO mediakraken, musicbrainz , public;
ALTER MATERIALIZED VIEW public.mkstack_bands SET SCHEMA musicbrainz;
ALTER MATERIALIZED VIEW musicbrainz.mkstack_bands OWNER TO metaman;

SELECT name, setting, source, boot_val, reset_val 
FROM pg_settings 
WHERE name = 'search_path';

mediakraken schema already exists!!!!!!!!!!!!!

kubectl -n mediakraken create secret generic db-password-admin \
  --from-literal=username=postgres \
  --from-literal=password=metamanadmin

apiVersion: v1
kind: Secret
metadata:
  name: db-password-admin
  namespace: mediakraken
type: Opaque
stringData:
  username: postgres
  password: metamanadmin

change cnpg setup/config to create schema musicbrainz owned by metaman
    CREATE SCHEMA musicbrainz; <- do by hand (done)
    build usage rights for metaman
    SET search_path = musicbrainz, mediakraken, public (done)

CREATE SCHEMA mediakraken;

recommended settings for browser stream
for browser playback
    ffmpeg -i "/mnt/share/MediaKraken_Test_Media/Movie/16_BLOCKS (2006)/extras/16 Blocks (2006).mkv" \
        -map 0:v:0 -map 0:a:0 \
        -c:v libx264 -preset fast -crf 20 -pix_fmt yuv420p \
        -g 60 -keyint_min 60 -sc_threshold 0 \
        -c:a aac -b:a 192k -ac 2 \
        -f hls -hls_time 4 -hls_playlist_type vod \
        -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 \
        /var/www/html/stream/16-blocks/index.m3u8


recommneded settings for browser stream with nvec
    ffmpeg -hwaccel cuda -hwaccel_output_format cuda \
        -i "/mnt/share/MediaKraken_Test_Media/Movie/16_BLOCKS (2006)/extras/16 Blocks (2006).mkv" \
        -map 0:v:0 -map 0:a:0 \
        -vf "hwdownload,format=nv12,setsar=853/720,format=yuv420p" \
        -c:v h264_nvenc -preset p4 -rc vbr -cq 20 \
        -g 60 -keyint_min 60 -sc_threshold 0 \
        -c:a aac -b:a 192k -ac 2 \
        -f hls -hls_time 4 -hls_playlist_type vod \
        -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 \
        /var/www/html/stream/16-blocks/index.m3u8


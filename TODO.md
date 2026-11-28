remote_inotify
    write rust program that will run on share hosts and send faninotify messages to mkwebaxum via api - must be logged in
    find directories to parse from json file (design it)
    specify IP for api access in above json file as well
    usename, password as well in json file

mkwebaxum
    add api endpoint for remote_inotify program above
    movie media detail.....the media version sections needs to allow the play button to specify audio channels and/or subtitles if any are available
    https://mk.mediakraken.media/user/metadata/person_detail/019c6465-06d7-7302-ad05-c90b7d5823d5 internal server error
    WARN mkwebapp: MKWEBAPP_SIGNING_KEY not set or shorter than 32 bytes; generating ephemeral key. Existing sessions will be invalidated
    movie metadata....background image stomps over poster and movie details (looks like overlap)
    metadata collections crashess
        [mkstack-webapp-64c8b89b-dz4z2] 2026-11-28T18:17:12.835783940Z called `Result::unwrap()` on an `Err` value: Database(PgDatabaseError { severity: Error, code: "42601", message: "syntax error at or near \"order\"", detail: None, hint: None, position: Some(Original(372)), where: None, schema: None, table: None, column: None, data_type: None, constraint: None, file: Some("scan.l"), line: Some(1236), routine: Some("scanner_yyerror") })
    metadata sports....select filter starts with...blows up

mktransaction
    accept audio channel and/or subtitles from play command


********** don't do  below this line**********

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


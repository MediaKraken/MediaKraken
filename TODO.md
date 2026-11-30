database effenciancy
    look at mk_lib_database, mkwebaxum metadata queries and determine if materizlied views would be a benefit as metadata tables are sumwhat static in their data (updated once a week lets say)

mkwebaxum
    move all added db queries to mk_lib_database so queries can be reused across apps
    https://mk.mediakraken.media/user/metadata/collection/1 500
    can we get more detail that just the url?  {"level":"error","message":"HTTP 500 response","method":"GET","module":"mkwebapp::loki_errors","path":"/user/metadata/collection/1","status":500} 
    admin  - monitoring..........add resources section, show all nodes in cluster, whether control or worker, then cpu/mem usage, cpu/mem available, cpu/mem requested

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


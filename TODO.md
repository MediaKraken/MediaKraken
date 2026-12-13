mkiradio
    find/scrape iradio stations and add to db
        https://mytuner-radio.com/radio
        https://www.internet-radio.com
        icecast list https://dir.xiph.org
        https://github.com/mikepierce/internet-radio-streams
        https://github.com/deroverda/recommended-radio-streams
        https://en.wikipedia.org/wiki/List_of_Internet_radio_stations
        https://www.getmeradio.com/stations/genre/

mkmetadata
    tv shows is saving " as pre/suffix of name.  movies are not
        will also need a cleanup script to fix current names in db

mkwebaxum
    metadata movie list - very slow after genre filter add?  any suggestions for index or material index that regens after every run of mkmetadata fetch
    metadata tv list - allow filter by genres
    cctv page, show up to 9 onvif camera streams in a grid pattern
    search results have the pre/suff of ", remove like movie metadata list does
    tv metadata, have the viewed be "half lit".....so, you've wathced, but not all episodes
    search results
        movie - add year after title, add favorite, watched, etc functionality like movie list

theater_roku
    needs to have a 'remember me' for login, typing username/pass on a roku is hell
    when trying to sign in....it gives a session timeout error and says to login again - loop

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


# outside of build step, hence have to re arg it below
ARG BRANCHTAG

FROM mediakraken/mkbase_rust_alpine:"${BRANCHTAG}" as planner-mkdownload
WORKDIR /mediakraken
ENV CARGO_INCREMENTAL=0
#ENV RUSTFLAGS="--Awarnings"

COPY . .

RUN cargo chef prepare --recipe-path recipe.json

####################################################################################################
## Cache/Build from Chef
####################################################################################################
FROM planner-mkdownload AS cargo-build-mkdownload
WORKDIR /mediakraken
ENV CARGO_INCREMENTAL=0
#ENV RUSTFLAGS="--Awarnings"

COPY --from=planner-mkdownload /mediakraken/recipe.json recipe.json

RUN cargo chef cook --release --target x86_64-unknown-linux-musl --recipe-path recipe.json

COPY ./ .

RUN cargo build --release --target x86_64-unknown-linux-musl \
  && cp /mediakraken/target/x86_64-unknown-linux-musl/release/mk* /mediakraken/target/.;
RUN ldd /mediakraken/target/mkdownload | tr -s '[:blank:]' '\n' | grep '^/' | \
  xargs -I % sh -c 'mkdir -p $(dirname /mediakraken/deps%); cp % /mediakraken/deps%;'

####################################################################################################
## Final image
####################################################################################################
FROM scratch
# otherwise throws file not found error
ADD alpine-minirootfs-x86_64.tar.gz /
# deps has full /usr/lib/x86_64-linux-gnu path.....hence copy to /
COPY --from=cargo-build-mkdownload /mediakraken/deps/* /

# yt-dlp comes from pip (not the glibc yt-dlp_linux release binary, which
# can't exec on this musl-based image) so it runs alongside dosage/subliminal.
# deno is yt-dlp's default JS runtime for YouTube's extraction challenges;
# ffmpeg lets yt-dlp merge DASH video+audio streams instead of capping at 360p.
RUN apk update && apk add --no-cache py3-pip libssl3 libcrypto3 ca-certificates deno ffmpeg \
 && rm -rf /var/cache/apk/* \
 && pip3 install --no-cache-dir yt-dlp==2026.03.17 dosage==3.2 cssselect==1.4.0 subliminal==2.6.0 --break-system-packages
 #&& pip3 install --no-cache-dir --trusted-host mksonatype -i http://mksonatype:8081/repository/pypi/simple dosage==3.0 cssselect==1.2.0 subliminal==2.2.1 --break-system-packages

# Import from builder.
COPY --from=cargo-build-mkdownload /etc/passwd /etc/passwd
COPY --from=cargo-build-mkdownload /etc/group /etc/group
COPY --from=cargo-build-mkdownload /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=cargo-build-mkdownload /wait /wait

# Copy our build
COPY --from=cargo-build-mkdownload /mediakraken/target/mkdownload /mkdownload

# Use an unprivileged user.
USER mediakraken:mediakraken

#!/usr/bin/env python3
"""Dump real guessit 4.5.5 output for a corpus of filenames (ground truth
for the mk_lib_guessit Rust rewrite)."""
import json
import sys

import guessit

CORPUS = [
    # movies
    "The.Matrix.1999.1080p.BluRay.x264-GRP.mkv",
    "The.Matrix.1999.2160p.BluRay.x265.10bit.HDR.TrueHD.7.1.Atmos-GROUP.mkv",
    "movie.name.2020.720p.web.h264-eztv.mkv",
    "Big.Buck.Hunters.2008.1080p.BluRay.x264-Fiend.mkv",
    "Inception.2010.1080p.BluRay.DTS.x264-VHS.mkv",
    "Movie.Name.2010.DVDRip.XviD-GROUP.avi",
    "Movie.Name.1995.DVDRip.AC3.XviD-GROUP.mkv",
    "Movie.Name.2020.1080p.BluRay.x264-GRP.part1.rar",
    "Movie.Name.2020.1080p.BluRay.x264-GRP.cd1.bin",
    "Movie.Name.2020.1080p.BluRay.AVC.DTS-HD.MA.5.1-GROUP.mkv",
    "Movie.Name.2020.1080p.BluRay.Remux.AVC.DTS-HD.MA.7.1-GROUP.mkv",
    "Movie.Name.2020.2160p.WEB-DL.DV.HDR.DDP5.1.x265-GROUP.mkv",
    "Movie.Name.2020.1080p.NF.WEB-DL.DDP5.1.H.264-PUB.mkv",
    "Movie.Name.2020.1080p.WEB-DL.DD5.1.H264-FGT.mkv",
    "Movie.Name.2020.1080p.WEB-DL.AAC2.0.H.264-GROUP.mkv",
    "Movie.Name.2020.PROPER.720p.WEBRip.x264-GROUP.mkv",
    "Movie.Name.2020.REPACK.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.EXTENDED.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.iNTERNAL.1080p.WEB.x264-GROUP.mkv",
    "Movie.Name.1985.REMASTERED.1080p.BluRay.x264-GROUP.mkv",
    "The.Lord.of.the.Rings.The.Fellowship.of.the.Ring.Extended.2001.1080p.BluRay.x264-GROUP.mkv",
    "The.Hobbit.An.Unexpected.Journey.2012.EXTENDED.1080p.BluRay.DTS.x264-GRP.mkv",
    "Interstellar.2014.1080p.BluRay.x265.DDP5.1.Atmos-GROUP.mkv",
    "Ocean's.Thirteen.2007.1080p.BluRay.x264-GROUP.mkv",
    "300.Rise.of.an.Empire.2011.1080p.BluRay.x264-GROUP.mkv",
    "Battlestar.Galactica.2003.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.1080p.BluRay.x264-GRP[EtHD].mkv",
    "Movie.Name.2020.3D.H-SBS.1080p.mkv",
    "Movie.Name.2020.720p.HDTV.x264-GROUP.mkv",
    "show.s01e01.720p.bluray.x264-group",
    "Movie Name (2020) [1080p] [WEB-DL] [x264].mkv",
    "movie.name.2020.1080p.bluray.x264-distortion.mkv",
    "Movie.Name.2020.DVDRip.XviD-GRP.avi",
    "Movie.Name.2020.HDRip.XviD-MoviX.avi",
    "Movie.Name.2020.BDRip.XviD-ViP3R.avi",
    "Movie.Name.2020.1080p.BluRay.DTS-HD.MA.5.1.x264-GROUP.mkv",
    "Movie.Name.2020.480p.DVDrip.XviD-GROUP.avi",
    "Movie.Name.2020.1080p.BluRay.x264-VETO.mkv",
    # tv
    "Show.S01E02.720p.WEB-DL.x264-GROUP.mkv",
    "Show.S01E01E02.1080p.AMZN.WEBRip.DDP5.1.x264-NTb.mkv",
    "Show.Season 2 Episode 5 HDTV x264-GROUP.mkv",
    "Show - 05x02 - Episode Name.mkv",
    "Show.S01.COMPLETE.720p.WEB-DL.x264-GROUP.mkv",
    "Battlestar.Galactica.S01.720p.BluRay.x264-GROUP.mkv",
    "show.s01e01.repack.720p.web.h264-group.mkv",
    "Show.S01E02.GERMAN.1080p.WEB-DL.x264-GROUP.mkv",
    "show.s01e01.720p.HDTV.x264-GROUP.mkv",
    "show.s01e01.hdtv.xvid-fqm.avi",
    "show.s01e01.720p.webrip.x264-aac.mkv",
    "Show.S01E01.Part.1.720p.WEB-DL.x264-GROUP.mkv",
    "The.Walking.Dead.S01E01.1080p.AMZN.WEB-DL.DDP5.1.H.264-NTb.mkv",
    "show.s01e01e02e03.720p.web-dl.x264-group.mkv",
    "Show.S01E02.1080p.WEB-DL.DDP5.1.H.264-PUB.mkv",
    # anime / fansub style
    "Anime.Series - 05 [1080p].mkv",
    "Anime.Series - 05v2 [Group] [1080p].mkv",
    "[SubGroup] Show Name - 05 [1080p].mkv",
    "[SubGroup] Anime Title S01E05 [1080p].mkv",
    # odd shapes
    "Some.Random.File.txt",
    "",
    "no_extension_file",
    "Movie.Name.2020.1080p.BluRay.x264-GRP.mkv.mkv",
    "movie.name.2020.1080p.bluray.x264-group.nfo",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.mp4",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.avi",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.mov",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.wmv",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.flv",
    "Show.S01E02.720p.WEB-DL.x264-GROUP.ts",
    "Movie.Name.2020.MULTi.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.FRENCH.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.DUAL.AUDIO.1080p.BluRay.x264-GROUP.mkv",
    "Movie.Name.2020.1080p.BluRay.Dual.Audio.x264-GROUP.mkv",
]

out = []
for name in CORPUS:
    try:
        result = guessit.guessit(name)
        entry = {"filename": name, "guessit": dict(result)}
    except Exception as exc:  # guessit should not raise, but be safe
        entry = {"filename": name, "error": str(exc)}
    out.append(entry)

with open(sys.argv[1] if len(sys.argv) > 1 else "/tmp/opencode/guessit_corpus.json", "w") as fh:
    json.dump(out, fh, indent=1, ensure_ascii=False, default=str)
print(f"wrote {len(out)} entries")

import { memo } from "react";
import { Clapperboard, ListPlus, Play } from "lucide-react";
import { api, fmt, type Track } from "../lib/api";
import { useLibrary } from "../state/library";
import { useRun, useToast } from "./Toast";
import { useLocked } from "../state/party";
import { Cover } from "./Cover";
import { AddToPlaylist } from "./Playlists";

export const TrackRow = memo(function TrackRow({
  track,
  showArt = true,
  isCurrent = false,
}: {
  track: Track;
  showArt?: boolean;
  isCurrent?: boolean;
}) {
  const run = useRun();
  const locked = useLocked();
  const { album } = useLibrary();
  const toast = useToast();
  const al = album(track.albumId);

  return (
    <div className={`track-row${isCurrent ? " is-current" : ""}`}>
      <button
        className="track-main"
        onClick={() =>
          run(api.enqueue([track.id]).then(() => toast(`Added “${track.title}” to the queue`)))
        }
        aria-label={`Add ${track.title} to the queue`}
      >
        {showArt ? (
          <Cover album={al} size={48} radius={8} />
        ) : (
          <span className="track-no">{track.trackNo ?? ""}</span>
        )}
        <span className="track-text">
          <span className="track-title">
            {track.title}
            {track.isVideo && <Clapperboard size={14} className="video-badge" aria-label="Music video" />}
          </span>
          <span className="track-sub">{track.artist}</span>
        </span>
        <span className="track-album">{al?.title}</span>
        <span className="track-dur">{fmt(track.duration)}</span>
      </button>
      {!locked && (
      <>
      <AddToPlaylist ids={[track.id]} label={`Add ${track.title} to a playlist`} />
      <button
        className="icon-btn"
        title="Play next"
        aria-label={`Play ${track.title} next`}
        onClick={() =>
          run(api.enqueue([track.id], true).then(() => toast(`“${track.title}” plays next`)))
        }
      >
        <ListPlus size={20} />
      </button>
      <button
        className="icon-btn"
        title="Play now"
        aria-label={`Play ${track.title} now`}
        onClick={() => run(api.play([track.id]))}
      >
        <Play size={20} />
      </button>
      </>
      )}
    </div>
  );
});

Signalsmith Stretch (https://github.com/Signalsmith-Audio/signalsmith-stretch)
and the two headers it needs from Signalsmith Linear
(https://github.com/Signalsmith-Audio/linear), both MIT (licences alongside),
copied unchanged. `jb_stretch.cpp` is JukeBox's own C interface to them,
compiled by build.rs and used from src/stretch.rs: the DJ mixer's key lock
(tempo changes without changing pitch).

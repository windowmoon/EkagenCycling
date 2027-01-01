# Route test data

Every file here is synthetic: circles drawn by a script, with made-up
elevations. None of them is a recording of a real ride. Do not add real
recordings, which can reveal where someone lives (spec 13.7).

| File | Contents |
|---|---|
| `hill-loop.gpx` | GPX track. A 4 km circle with one hill: 100 m at the start, 160 m halfway. |
| `hill-loop.fit` | FIT course written by `make_fit.py`: a 4 km circle with the same hill as `hill-loop.gpx`, around 35°N 135°E. |
| `no-elevation.gpx` | GPX route (`rte`) without elevation. A 2 km circle. |
| `南半球の周回.tcx` | TCX course in the southern and western hemispheres, 3 km, two 20 m bumps. The file name is deliberately not ASCII. |

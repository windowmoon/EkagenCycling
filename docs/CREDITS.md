# Credits

Sources and licenses of third-party material used by Ekagen Cycling.

Every third-party asset must be listed here before it is committed.

## Bundled assets

### 3D parts: Kenney kits

Building, tree, boat and train models in `assets/parts/generic/`, by Kenney (<https://kenney.nl>),
under Creative Commons Zero (CC0 1.0):
<https://creativecommons.org/publicdomain/zero/1.0/>.

| Kit | Version | Source | Files used |
|---|---|---|---|
| City Kit (Suburban) | 2.0 | <https://kenney.nl/assets/city-kit-suburban> | 21 buildings (`building-type-*.glb`), `colormap.png` |
| City Kit (Commercial) | 2.1 | <https://kenney.nl/assets/city-kit-commercial> | 19 buildings (`building-*.glb`), `colormap.png` |
| City Kit (Industrial) | 2.0 | <https://kenney.nl/assets/city-kit-industrial> | 20 buildings (`building-*.glb`), `colormap.png` |
| Nature Kit | 2.1 | <https://kenney.nl/assets/nature-kit> | 27 trees (`tree_*.glb`) |
| Train Kit | 1.1 | <https://kenney.nl/assets/train-kit> | 41 locomotives, wagons and railcars (`train-*.glb`), `colormap.png` |
| Watercraft Kit | 2.1 | <https://kenney.nl/assets/watercraft-pack> | 25 boats (`boat-*.glb`), 8 ships (`ship-*.glb`), `colormap.png` |

The files are unmodified copies from the "GLB format" folder of each kit
("GLTF format" for the Nature Kit),
downloaded on 2027-01-01. Each kit's `License.txt` is kept next to its files.
`assets/parts/generic/partset.ron` describes the parts and names the source
of each one.

## Fonts

None bundled yet. The diagnostic screen uses the default font embedded in
Bevy.

## Data sources

### Map data: OpenStreetMap

Map data © OpenStreetMap contributors, available under the Open Database
License (ODbL) 1.0: <https://www.openstreetmap.org/copyright>.

The data is downloaded on demand as regional extracts from Geofabrik
(<https://download.geofabrik.de/>). The project does not redistribute it;
each user's copy comes directly from the provider. The application shows
"Map data © OpenStreetMap contributors" on screen whenever the data is in
use.

### Elevation: Terrain Tiles

Elevation data is downloaded on demand from Terrain Tiles, hosted on Amazon
Web Services as part of the Registry of Open Data:
<https://registry.opendata.aws/terrain-tiles>. The project does not
redistribute this data; each user's copy comes directly from the provider.

Terrain Tiles was assembled by Mapzen from the sources below. The attribution
required by each source is in the provider's own document, which is the
authority: <https://github.com/tilezen/joerd/blob/master/docs/attribution.md>.

- Mapzen
- ArcticDEM terrain data: DEM(s) were created from DigitalGlobe, Inc.,
  imagery and funded under National Science Foundation awards 1043681,
  1559691, and 1542736
- Australia terrain data: © Commonwealth of Australia (Geoscience Australia)
  2017
- Austria terrain data: © offene Daten Österreichs – Digitales Geländemodell
  (DGM) Österreich
- Canada terrain data: contains information licensed under the Open
  Government Licence – Canada
- Europe terrain data: produced using Copernicus data and information funded
  by the European Union – EU-DEM layers
- Global ETOPO1 terrain data: U.S. National Oceanic and Atmospheric
  Administration
- Mexico terrain data: source: INEGI, Continental relief, 2016
- New Zealand terrain data: Copyright 2011 Crown copyright (c) Land
  Information New Zealand and the New Zealand Government (All rights
  reserved)
- Norway terrain data: © Kartverket
- United Kingdom terrain data: © Environment Agency copyright and/or database
  right 2015. All rights reserved
- United States 3DEP (formerly NED) and global GMTED2010 and SRTM terrain
  data: courtesy of the U.S. Geological Survey

This list follows the "Required attribution when using Mapzen's hosted
service" section of that document, as read on 2026-12-31.

## Software dependencies

The licenses of all Rust crates the application is built from are listed in
`THIRD-PARTY-LICENSES.html`, which is generated at release time and shipped
with every distribution.

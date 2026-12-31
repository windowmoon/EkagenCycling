# Credits

Sources and licenses of third-party material used by Ekagen Cycling.

Every third-party asset must be listed here before it is committed.

## Bundled assets

None yet.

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

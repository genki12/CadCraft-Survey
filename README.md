<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.cadcraft.png" width="112" height="112" alt="CADCraft icon: a drafting set square and compass arc on a blue grid tile">
</p>

<h1 align="center">CadCraft Survey</h1>

<p align="center">
  <b>Free CAD for land surveyors in Texas. Survey points, State Plane coordinates, TIN surfaces and contours, aerial imagery and Google Earth export, in your browser or on your desktop.</b><br>
  <sub>Based on <a href="https://github.com/storytold/cadcraft">CADCraft</a> by the ArtCraft team.</sub>
</p>

<p align="center">
  <img src="docs/images/survey-aerial.png" alt="CadCraft Survey: 25 survey points with number, elevation and description labels and a red boundary, drawn over the live Esri World Imagery aerial background in Texas South Central State Plane coordinates" width="100%">
  <br><sub>Sample points over the live aerial background, Texas South Central zone, drawing scale 1" = 40'. Imagery: Esri, Vantor, Earthstar Geographics, and the GIS User Community.</sub>
</p>

> [!WARNING]
> **Not a survey. No surveying services.** CadCraft Survey is a free drafting tool for reference
> only. Its author does not offer land surveying or any other professional services, and nothing
> it produces is a survey, a boundary determination, or a professional opinion. In Texas, only a
> Registered Professional Land Surveyor (RPLS) may practice land surveying. Coordinates,
> conversions, imagery and exported files can be wrong: don't rely on them for title, boundary,
> construction or any professional purpose without verification by a licensed surveyor. The
> software is provided "as is", without warranty, and you use it at your own risk; the author is
> not liable for any loss, including lost or corrupted data, drawings or work. Save often and keep
> backups. See [Disclaimer](#disclaimer).

## What it is for

CadCraft Survey is for surveyors, technicians and engineers who need to get field points into
a drawing, see them on an aerial, check and clean them up, and send them on. That means in CAD as DXF,
to a spreadsheet as CSV, or to a client or crew in Google Earth as KMZ. You don't need a CAD
licence, and the web version doesn't need an install.

It is a full 2D/3D CAD program underneath (lines, polylines, arcs, layers, blocks, dimensions,
hatches, text, layouts, plotting, DXF and DWG), so the drawing can be finished in the same place.

## Survey features

| | |
|---|---|
| **Texas State Plane** | All 10 Texas zones, on NAD83 (EPSG 2275–2279) or NAD27 (EPSG 32037–32041), in US survey feet. The zone is saved in the DXF. Properties shows the cursor's and the selection's latitude and longitude, and Survey ▸ State Plane ▸ Coordinate Zone and Go To… jumps to a typed northing/easting (commas are fine) or lat/long. Projection results match PROJ to 0.01 ft. |
| **Aerial imagery** | A live aerial background that follows the view, with no download step. You can choose Esri World Imagery (the newest) or USGS NAIP (public domain). You can also place an aerial image in the drawing so that it plots. |
| **Import points** | Reads `Point, Northing, Easting, Elevation, Description` (PNEZD) or `Point, Latitude, Longitude, Elevation, Description` files. Fields can be separated by commas, tabs or spaces. Lat/long can be decimal degrees or degrees-minutes-seconds. Header lines are skipped and reported. |
| **Legal descriptions** | Survey ▸ Survey Data ▸ Import Legal Description…: paste a metes-and-bounds description (or choose a PDF, scanned image, Word or text file) and it is read into courses and calls, then plotted in the drawing's zone as boundary, ties, monuments and labels, grouped and on their own layers. Check every course against the deed — the reader is a helper, not a surveyor. |
| **KMZ / KML import** | Survey ▸ Survey Data ▸ Import KMZ/KML…: Google Earth files land in the drawing's zone — polygons and paths become polylines, placemarks become points with their names, on a layer named after the file. |
| **Add points** | Click on the drawing or type coordinates as northing/easting or lat/long, then enter the elevation and description. Points are numbered automatically. |
| **Point blocks** | Each point is a block with number, elevation and description attributes on their own layers (PNTS, PNT-NO, PNT-ELEV, PNT-DESC). The markers are X, circle, square and triangle, or any block in the drawing. The blocks are annotative: change the drawing scale (1" = 20', 40', 100'…) and the markers and labels resize while staying on their point. |
| **Point List** | A table of every point: number, northing, easting, elevation, description, layer, block, latitude and longitude. Sort any column, and filter with text, `>40`, `<=45.5` or ranges like `100..200`. Selecting rows selects the points in the drawing. Zoom to them, change their layer or block, or export them. |
| **Line and curve labels** | Choose Survey ▸ Annotate ▸ Label Lines and Arcs (or the toolbar button), then click each line, arc or polyline segment; each one is labelled as you click it (type W to label a whole polyline). Lines and straight segments get the grid bearing above and the distance below. Arcs and curved segments get radius and length above, and delta, chord bearing and chord below. Labels are annotative like the points, and they follow their linework: move or stretch a line and its label updates; erase it and the label goes too. |
| **Fonts and text formatting** | 34 fonts are built in, so the browser version has real choices: Liberation Sans, Serif and Mono (spaced like Arial, Times New Roman and Courier New), Carlito and Caladea (spaced like Calibri and Cambria), PT Sans Narrow for tight labels, B612 (technical), Architects Daughter (hand lettering), DejaVu (wide symbol coverage) and Noto Sans, most with bold and italic. Drawings that name Arial, Times, Courier, Calibri, Cambria, Arial Narrow or Verdana are drawn with a built-in stand-in where those fonts are missing. Select any text, label or point and Properties offers Font, Bold, Italic and Underline (plus plotted text height for labels and points); with nothing selected, Text font sets the font for new text. |
| **Survey menu** | Every survey tool is in one menu: State Plane (zone, go to coordinates), Survey Data (import, export, list and create points, legal descriptions, KMZ), Surface (TIN, contours, volumes, elevation query), Annotate (line labels; bold, italic, underline) and Aerial Image (live background, place an image). |
| **Print to your printers** | In the Plot dialog (File > Print, Ctrl+P) choose Printer/plotter **System Printer** and press OK: the browser's print dialog opens with the sheet, listing the computer's printers (the desktop app opens the PDF in the system viewer to print). Pick *Actual size* there for a print at scale. |
| **KMZ for Google Earth** | Points, linework, or both, for everything or only the selection. Clicking a point shows its number, northing, easting and description. Lines, polylines, arcs, circles and splines keep their CAD colours, in one folder per layer. Layers that are turned off are left out. |
| **TIN surfaces and contours** | Survey ▸ Surface ▸ Surface: TIN and Contours… (or type `TIN` / `CONTOUR`): the drawing's survey points are triangulated (Delaunay) into a surface, drawn as a wireframe on layer `TIN`, and contoured at any interval — index contours every N intervals get a heavier lineweight on `CONTOUR-INDEX`, and elevation labels run along the contours on `CONTOUR-LBL`, turned with the line. Selected polylines can be forced in as breaklines (ridges, curbs, streams); a boundary ring keeps only the triangles inside. Surfaces are stateless: edit a point, run it again, get the new surface. |
| **Cut and fill volumes** | Type `SURFVOL` (or the Surface window's Volume tab): exact cut and fill between the surface and a plane at a given elevation, triangle by triangle, or against a second set of points on a grid. Cubic feet and yards, acres, average depths, net. |
| **Surface elevation at a point** | Type `TINELEV`: the surface's interpolated elevation where you need it (the triangle it falls in, barycentrically), or a clear "outside the surface". |

<p align="center">
  <img src="docs/images/survey-pointlist.png" alt="The Point List window: a sortable table of survey points with number, northing, easting, elevation, description, a layer and a block drop-down per row, and latitude and longitude, with filter, zoom, CSV and KMZ buttons" width="100%">
  <br><sub>The Point List: sort, filter, select, re-layer, change the block, zoom, and export CSV or KMZ.</sub>
</p>

## A typical job

1. **Set the zone:** click the globe button (Survey ▸ State Plane ▸ Coordinate Zone and Go To…) and pick your zone,
   e.g. *Texas South Central (NAD83) EPSG:2278*. The aerial background appears behind the drawing.
2. **Import the field file:** click the points button (Survey ▸ Survey Data ▸ Import Points…), and choose your
   PNEZD or lat/long CSV. Pick the drawing scale so the labels read well when plotted.
3. **Check the points:** open the Point List (Survey ▸ Survey Data ▸ List Points…), sort by description or filter (`TBM`, `>45`,
   `100..150`), and zoom to anything that looks wrong. Change layers or markers there.
4. **Draw and label:** draw linework and boundaries with the full CAD tool set, then label
   bearings, distances and curves (Survey ▸ Annotate ▸ Label Lines and Arcs) and pick fonts, bold or
   underline for notes in Properties.
5. **Surface it:** open the Surface window (Survey ▸ Surface ▸ Surface: TIN and Contours…) and
   draw the TIN and contours from the points; select a ridge or curb polyline first to force it in
   as a breakline. The Volume tab reports cut and fill against a design elevation.
6. **Send it:** save as DXF, export the points to CSV, and export a KMZ (Survey ▸ Survey Data ▸ Export KMZ…)
   for anyone who just needs to see it in Google Earth.

## Getting started

**In the browser:** build the web version and serve the folder over http (the browser won't load it
from a `file://` path):

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk
cd apps/cadcraft-web && trunk build --release     # output in dist/web
cd ../../dist/web && python3 -m http.server 8766  # then open http://localhost:8766/
```

**On the desktop** (Linux, Windows, macOS):

```sh
cargo run --release -p cadcraft
```

Both need Rust 1.95 or later ([rustup](https://rustup.rs/)). The aerial background needs an
internet connection. Everything else works offline.

## Limits to know about

- Texas State Plane zones only (for now). The live aerial background is for the NAD83 zones.
- Aerial imagery is reference only, not survey grade. Placed aerial images are not stored in
  the DXF.
- KMZ linework covers lines, polylines, arcs, circles, ellipses, splines and 3D polylines. Text,
  hatches, dimensions and the contents of blocks other than survey points are not exported.
- Surfaces: up to 10,000 points each; a boundary ring keeps triangles whose centroid falls inside
  (an approximation at the edge, not an exact clip); breakline vertices snap to survey points
  within 0.5 ft (the `snap` parameter) and a breakline that cannot be forced is reported, never
  guessed; volumes against a second surface use a grid (default 100 × 100 cells) and are
  approximate — finer with more cells; volumes against a plane are exact.

## Disclaimer

**The author of CadCraft Survey does not offer land surveying or any other professional
services.** CadCraft Survey is free software for general drafting and reference. Nothing it
produces is a survey, a boundary determination, a legal description or a professional opinion,
and using it creates no surveyor–client or other professional relationship. In Texas, only a
Registered Professional Land Surveyor (RPLS) licensed by the Texas Board of Professional
Engineers and Land Surveyors may practice land surveying.

**Do not rely on the results.** Coordinates, State Plane and datum conversions, imported or
computed points, aerial imagery, and DXF, CSV and KMZ output can be wrong or incomplete. Do not
use them in place of a survey, or for title, boundary, conveyance, construction, permitting or any
other professional or legal purpose. Check everything against the source data and have a licensed
surveyor verify anything that matters.

**Use at your own risk.** The software is provided "as is", without warranties of any kind,
express or implied, including accuracy, merchantability, fitness for a particular purpose and
non-infringement (see also the warranty and liability sections of the [MIT](LICENSE-MIT) and
[Apache-2.0](LICENSE-APACHE) licenses). To the fullest extent the law allows, neither the author of
CadCraft Survey nor the CADCraft authors are liable for any loss or damage arising from its use or
inability to use it, including lost, corrupted or unsaved data, drawings or work, and decisions
made in reliance on it. Save your work often and keep your own backups.

## Credit

**CadCraft Survey is based on [CADCraft](https://github.com/storytold/cadcraft) by the ArtCraft team
and the CADCraft contributors.** Nearly all of this program (the CAD engine, drawing tools, DXF/DWG
support, user interface and the browser build) is their work, used under their MIT OR Apache-2.0
license. Please star, use and support [the original project](https://github.com/storytold/cadcraft).
Its own documentation for the CAD program (commands, fonts, the CLI, agents and MCP,
architecture) is kept here as [CADCRAFT.md](CADCRAFT.md).

This fork is independent: it is not made, sponsored or endorsed by the ArtCraft team, and it is not
an ArtCraft product. Please report problems with the survey features here, not upstream.

Aerial imagery comes from [Esri World Imagery](https://www.arcgis.com/home/item.html?id=10df2279f9684e4a9f6a7f08febac2a9)
(Esri, Vantor, Earthstar Geographics and the GIS User Community; subject to Esri's terms) and
[USGS NAIP](https://www.usgs.gov/centers/eros/science/usgs-eros-archive-aerial-photography-national-agriculture-imagery-program-naip)
(public domain). It is fetched live and is not part of this repository.

The built-in fonts are open-licence fonts used under their own licences, which are included in
[crates/fonts/bundled/licenses](crates/fonts/bundled/licenses): Liberation (Red Hat), Carlito,
Caladea, PT Sans Narrow (ParaType), B612, Architects Daughter (Kimberly Geswein) and Noto Sans
(Google) under the SIL Open Font License 1.1, and DejaVu under the Bitstream Vera license. See
[ATTRIBUTION.md](ATTRIBUTION.md) for each file.

## License

Same as CADCraft: [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
Copyright (c) 2026 ArtCraft Team and the CADCraft contributors; the survey additions are offered under
the same terms. Required notices are in [NOTICE](NOTICE), and bundled assets are listed in
[ATTRIBUTION.md](ATTRIBUTION.md).

The ArtCraft name and logos are trademarks of the ArtCraft Team and are not covered by the license.
As their [brand terms](docs/brand/LICENSE-brand.txt) require of modified versions, this fork does not
use them. CADCraft is not affiliated with Autodesk, Inc.; AutoCAD and DWG are trademarks of
Autodesk, Inc.

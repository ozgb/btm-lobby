# /// script
# dependencies = ["fonttools"]
# ///
"""Makes BtmLobbyDisplay.ttf: Jersey 15 with the figure 1 of Pixelify Sans Bold.

Jersey 15's own 1 looks like a bracket ("1v1"). Both fonts are under the SIL Open Font License,
which lets a changed copy be shared under another name.

    uv run make_display_font.py Jersey15-Regular.ttf 'PixelifySans[wght].ttf'
"""
import sys
from fontTools.misc.transform import Scale
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

NAME = "Btm Lobby Display"
jersey, pixelify = TTFont(sys.argv[1]), TTFont(sys.argv[2])
bold = instantiateVariableFont(pixelify, {"wght": 700})
glyphs, one = bold.getGlyphSet(), bold.getBestCmap()[ord("1")]
target = jersey.getBestCmap()[ord("1")]
# as tall as Jersey's capitals
height = jersey["glyf"][jersey.getBestCmap()[ord("H")]].yMax
bold["glyf"][one].recalcBounds(bold["glyf"])
scale = height / bold["glyf"][one].yMax
pen = TTGlyphPen(None)
glyphs[one].draw(TransformPen(Cu2QuPen(pen, 1.0), Scale(scale)))
glyph = pen.glyph()
glyph.recalcBounds(jersey["glyf"])
jersey["glyf"][target] = glyph
jersey["hmtx"][target] = (round(glyphs[one].width * scale), glyph.xMin)
for table in ("GSUB", "GPOS", "DSIG"):
    if table in jersey:
        del jersey[table]
for record in jersey["name"].names:
    if record.nameID in (1, 3, 4, 16):
        record.string = NAME
    elif record.nameID == 6:
        record.string = NAME.replace(" ", "")
jersey.save("BtmLobbyDisplay.ttf")

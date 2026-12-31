-- The time of the match in a corner of the screen.
local CORNER = Client.setting(1)
local RIGHT, BOTTOM = CORNER % 2 == 1, CORNER >= 2
local WIDTH, HEIGHT = 60, 16

Client.on("drawscreen", function()
  local s = UI.state()
  local seconds = Client.tick() // 30
  local left = RIGHT and s.screenW - WIDTH - 4 or 132
  local top = BOTTOM and s.screenH - 32 - HEIGHT - 4 or 36
  Draw.fill(left, top, left + WIDTH, top + HEIGHT, 0)
  Draw.text(left + 4, top + 3, string.format("%d:%02d", seconds // 60, seconds % 60), 255)
end)

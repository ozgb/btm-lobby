-- The level of every unit for one use of the hook VeterancyLevel (btm's specs/hooks.md): the first setting is the level.
local LEVEL = Mod.setting(1)

Mod.on("VeterancyLevel", function(unit, use)
  if use == USE then return LEVEL end
end)

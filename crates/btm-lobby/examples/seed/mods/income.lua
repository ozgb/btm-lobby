-- What every player gets of its income, in percent.
local PERCENT = Mod.setting(1)

Mod.on("ResourceIncome", function()
  return PERCENT * 10
end)

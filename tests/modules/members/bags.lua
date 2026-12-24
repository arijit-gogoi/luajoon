local Bag = {}
Bag.__index = Bag

function Bag:add(value)
  if not self:has(value) then
    self.size = self.size + 1
    self[self.size] = value
  end
  return self
end

function Bag:has(value)
  for i = 1, self.size do
    if self[i] == value then return true end
  end
  return false
end

function Bag:all() return self end

return { newBag = function() return setmetatable({ size = 0 }, Bag) end }

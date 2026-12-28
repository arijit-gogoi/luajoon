-- Which test clock the code that runs now goes by, if any. Whatever asks for the time looks
-- here first. test_clock.lua sets it; this is apart so that nothing else has to load that.

---@class luajoon.Clock
---@field running luajoon.TestClock?
return {}

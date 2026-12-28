local config = require("luajoon.secret")
local metrics = require("luajoon.metrics")

describe("metrics", function()
  it("refuses what would give wrong numbers", function()
    local counter = metrics.newCounter("spec_things", "Things.")
    assert.has_error(function() counter:add(-1) end, "a counter only goes up; use `newGauge` for what also goes down")
    assert.has_error(function() counter:add(0 / 0) end, "a metric can't take a value that isn't a number (NaN)")
    assert.has_error(function() counter:add(1, { ["a-b"] = "x" }) end,
      "`a-b` can't be the name of a label, which has letters, digits and `_`")
    assert.has_error(function() metrics.newCounter("a b", "") end,
      "`a b` can't be the name of a metric, which has letters, digits and `_`")
    assert.has_error(function() metrics.newGauge("luajoon_x", "") end,
      "names of metrics that begin with `luajoon_` are for the server's own")
    assert.has_error(function() metrics.newGauge("spec_things_total", "") end,
      "the metric `spec_things_total`: another kind of metric has this name already")
    assert.equal(0, counter:value())
  end)

  it("tells labels apart, and hides secrets", function()
    local counter = metrics.newCounter("spec_labels", "Labels.")
    counter:add(1, { a = 'x",b="y' })
    assert.equal(0, counter:value({ a = "x", b = "y" }))
    local password = config.make("hunter22")
    counter:add(1, { a = config.reveal(password) })
    assert.equal(1, counter:value({ a = "<secret>" }))
  end)
end)

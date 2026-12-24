local Effect = require("luajoon.effect")
local datastar = require("luajoon.datastar")
local html = require("luajoon.html")
local h = require("helper")

-- What a live page sends, with the time of each event.
local function record(body)
  return Effect.gen(function()
    local out = {}
    datastar.live(body).stream(function(text)
      out[#out + 1] = text:gsub("\n", "|")
    end)
    return out
  end)
end

describe("datastar", function()
  it("sends something while nothing happens", function()
    local exit = h.run(record(function(page)
      Effect.run(Effect.sleep(20000))
      page.remove("#a")
      -- It came after 20 seconds, so nothing is needed at 30.
      Effect.run(Effect.sleep(20000))
    end))
    local event = "event: datastar-patch-elements|data: selector #a|data: mode remove||"
    assert.are.same({ ":||", event }, exit.value)
  end)

  it("wants an id on what `patch` gets", function()
    local function patch(text)
      return h.run(record(function(page) page.patch(html.trusted(text)) end))
    end
    for _, good in ipairs({ '<p id="a">x</p>', '\n<p class="b" id="a">x</p>', "<!DOCTYPE html><html><p>x</p></html>" }) do
      assert.are.equal("Success", patch(good)._op)
    end
    for _, bad in ipairs({ "<p>x</p>", '<p data-id="a">x</p>', '<p><b id="a">x</b></p>', "text", "" }) do
      assert.are.equal("Failure", patch(bad)._op)
    end
  end)
end)

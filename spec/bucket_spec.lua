local bucket = require("luajoon.bucket")

describe("bucket", function()
  it("reads addresses", function()
    local one = bucket.parse("https://KEY:a%2Fb%2B@abc.r2.cloudflarestorage.com/pictures/")
    assert.same({
      scheme = "https", host = "abc.r2.cloudflarestorage.com", path = "/pictures", key = "KEY", secret = "a/b+",
      region = "us-east-1",
    }, one)
    for address, region in pairs({
      ["https://k:s@s3.eu-west-1.amazonaws.com/b"] = "eu-west-1",
      ["https://k:s@my-b.s3.ap-south-1.amazonaws.com"] = "ap-south-1",
      ["https://k:s@s3.us-west-004.backblazeb2.com/b"] = "us-west-004",
      ["https://k:s@s3.amazonaws.com/b"] = "us-east-1",
      ["http://k:s@localhost:9000/b?region=home"] = "home",
    }) do
      assert.equal(region, bucket.parse(address).region, address)
    end
  end)

  it("refuses other addresses", function()
    for _, address in ipairs({
      "", "file:x", "https://host/b", "https://key@host/b", "ftp://k:s@host/b", "https://k:a/b@host/b",
      "https://k:s@host/a b", "https://k:s@host/b?regoin=x", "https://k:s@host/b?region=a/b", "https://k:s@host/b?x",
    }) do
      assert.is_nil(bucket.parse(address), address)
    end
  end)

  -- These need OpenSSL, which only LuaJIT can call here.
  if not rawget(_G, "jit") then return end

  local function hex(text) return (text:gsub(".", function(c) return ("%02x"):format(c:byte()) end)) end

  it("works out HMAC as RFC 4231 does", function()
    assert.equal("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
      hex(bucket.hmac("Jefe", "what do ya want for nothing?")))
    assert.equal("60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
      hex(bucket.hmac(("\170"):rep(131), "Test Using Larger Than Block-Size Key - Hash Key First")))
  end)

  it("signs as in the example of AWS", function()
    -- "GET Object" in "Signature Calculations for the Authorization Header" of the S3 API reference.
    local storage = {
      host = "examplebucket.s3.amazonaws.com", region = "us-east-1",
      key = "AKIAIOSFODNN7EXAMPLE", secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    }
    local headers = bucket.sign(storage, "GET", "/test.txt", "", "20130524T000000Z", { range = "bytes=0-9" })
    assert.equal("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, "
      .. "SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, "
      .. "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41", headers.authorization)
  end)
end)

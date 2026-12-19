--[[ @summary Pure-Luau SC13 Stuck Load Fix: replaces SimCity's EAWebKit time callback
     result with host wall time through Simoder's Hook API and unlatches a latched lastTime.
     No native code, no raw patches, no Native Trust prompt. ]]

local UNLATCH_HOLD_SECONDS = 0.4
local LEASE_RETRY_SECONDS = 1.0

local hooks = nil
local clock_time = nil
local post_hook = nil
local last_lease = nil
local unlatch_at = nil
local enabled = false
local post_error_logged = false
local lease_error_logged = false
local lease_wait_logged = false
local lease_next_retry = 0

local function log(message)
    print("[stuck-load-fix] " .. message)
end

local function post_ready()
    return hooks ~= nil and hooks.isReady("clock.SimCity.appTimeCallback")
end

local function lease_ready()
    return hooks ~= nil and hooks.isReady("clock.EAWebKit.lastTime")
end

local function ensure_post_hook()
    if post_hook or not hooks or not post_ready() then
        return
    end
    local ok, record = pcall(function()
        return hooks.post("clock.SimCity.appTimeCallback", "stuck-load-fix", function()
            return clock_time.unixSeconds()
        end)
    end)
    if ok and record ~= nil then
        post_hook = record
        post_error_logged = false
        log("installed high-precision appTimeCallback post hook via Simoder Hook API")
    elseif not post_error_logged then
        post_error_logged = true
        log("appTimeCallback post hook install failed: " .. tostring(record))
    end
end

local function ensure_last_time_lease()
    if last_lease or not hooks then
        return
    end
    if not lease_ready() then
        lease_next_retry = (clock_time and clock_time.unixSeconds() or 0) + LEASE_RETRY_SECONDS
        if not lease_wait_logged then
            lease_wait_logged = true
            log("clock.EAWebKit.lastTime seam is not ready yet; will retry")
        end
        return
    end
    local ok, record = pcall(function()
        return hooks.install({ target = "clock.EAWebKit.lastTime", kind = "data" })
    end)
    if ok and record ~= nil and record.id ~= nil then
        last_lease = record
        lease_error_logged = false
        lease_wait_logged = false
        lease_next_retry = 0
        log("acquired clock.EAWebKit.lastTime data lease")
        if post_hook then
            log("active: appTimeCallback post hook + lastTime data lease")
        end
    elseif not lease_error_logged then
        lease_error_logged = true
        log("clock.EAWebKit.lastTime data lease failed: " .. tostring(record))
    end
end

local function is_finite_number(value)
    return type(value) == "number" and value == value and value ~= math.huge and value ~= -math.huge
end

local function check_latch()
    if not last_lease or not clock_time then
        return
    end
    local mono = clock_time.monotonicSeconds()
    if unlatch_at then
        if mono >= unlatch_at then
            local ok, err = pcall(function()
                hooks.write(last_lease.id, clock_time.unixSeconds())
            end)
            unlatch_at = nil
            if ok then
                log("released latched clock; back on real time")
            else
                log("failed to release latched clock: " .. tostring(err))
            end
        end
        return
    end
    local ok, value = pcall(function()
        return hooks.read(last_lease.id)
    end)
    if not ok or not is_finite_number(value) then
        return
    end
    local now = clock_time.unixSeconds()
    if value > now + 1.0 then
        local ahead = value - now
        local wrote, err = pcall(function()
            hooks.write(last_lease.id, value + 1.0)
        end)
        if wrote then
            unlatch_at = mono + UNLATCH_HOLD_SECONDS
            log(string.format("clock latched %.1fs ahead; passing latched+1s so overdue timers fire", ahead))
        else
            log("failed to start clock unlatch: " .. tostring(err))
        end
    end
end

local exports = {}

function exports.onEnable(api)
    if not api or not api.hooks or not api.time then
        log("Simoder Hook API or api.time unavailable; clock fix inactive")
        return
    end
    hooks = api.hooks
    clock_time = api.time
    post_hook = nil
    last_lease = nil
    unlatch_at = nil
    post_error_logged = false
    lease_error_logged = false
    lease_wait_logged = false
    lease_next_retry = 0
    enabled = true
    ensure_post_hook()
    ensure_last_time_lease()
    if post_hook and last_lease then
        log("active: appTimeCallback post hook + lastTime data lease")
    end
    if last_lease then
        check_latch()
    end
end

function exports.onTick(deltaSeconds)
    if not enabled then
        return
    end
    if not post_hook then
        ensure_post_hook()
    end
    if not last_lease
        and clock_time
        and clock_time.unixSeconds() >= lease_next_retry then
        ensure_last_time_lease()
    end
    if last_lease then
        check_latch()
    end
end

function exports.onDisable()
    if not enabled then
        return
    end
    enabled = false
    if unlatch_at and last_lease and hooks then
        pcall(function()
            hooks.write(last_lease.id, clock_time.unixSeconds())
        end)
    end
    unlatch_at = nil
    if post_hook and hooks then
        pcall(function() hooks.remove(post_hook.id) end)
    end
    post_hook = nil
    if last_lease and hooks then
        pcall(function() hooks.remove(last_lease.id) end)
    end
    last_lease = nil
    log("disabled; clock hook and lastTime lease released")
end

return exports

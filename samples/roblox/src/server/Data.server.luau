--!strict
local DataStoreService = game:GetService("DataStoreService")
local Players = game:GetService("Players")

local store = DataStoreService:GetDataStore("Coins")

local function onJoin(player: Player)
	local stats = Instance.new("Folder")
	stats.Name = "leaderstats"
	local coins = Instance.new("IntValue")
	coins.Name = "Coins"
	coins.Value = store:GetAsync(tostring(player.UserId)) or 0
	coins.Parent = stats
	stats.Parent = player
end

Players.PlayerAdded:Connect(onJoin)

Players.PlayerRemoving:Connect(function(player)
	local ok, problem = pcall(function()
		store:UpdateAsync(tostring(player.UserId), function()
			return player.leaderstats.Coins.Value
		end)
	end)
	if not ok then
		warn("could not save", problem)
	end
end)

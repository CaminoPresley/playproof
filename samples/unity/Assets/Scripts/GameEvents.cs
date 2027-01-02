using System;

public static class GameEvents
{
    public static event Action<int> CoinTaken;
    public static event Action<string> RoomEntered;

    public static void RaiseCoinTaken(int amount) => CoinTaken?.Invoke(amount);
    public static void RaiseRoomEntered(string room) => RoomEntered?.Invoke(room);
}

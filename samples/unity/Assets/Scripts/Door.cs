using System.Collections;
using UnityEngine;
using UnityEngine.SceneManagement;

public class Door : MonoBehaviour
{
    [SerializeField] Transform target;
    [SerializeField] string nextRoom;
    [SerializeField] PlayerInputGate input;

    void Start()
    {
        GameEvents.RoomEntered += OnRoomEntered;
    }

    void OnRoomEntered(string room)
    {
        if (room == nextRoom)
        {
            OpenSlowly();
        }
    }

    IEnumerator OpenSlowly()
    {
        for (var t = 0f; t < 1f; t += Time.deltaTime)
        {
            transform.localPosition = Vector3.Lerp(Vector3.zero, Vector3.up * 3f, t);
            yield return null;
        }
    }

    public void Enter(GameObject who)
    {
        input.enabled = false;
        if (who.GetComponent<Player>() == null)
        {
            return;
        }
        who.transform.position = target.position;
        input.enabled = true;
    }

    public IEnumerator Pause()
    {
        Time.timeScale = 0f;
        yield return new WaitForSeconds(1f);
        Time.timeScale = 1f;
    }

    public IEnumerator Leave()
    {
        var loading = SceneManager.LoadSceneAsync(nextRoom);
        while (!loading.isDone)
        {
            yield return null;
        }
    }

    public void LeaveNow()
    {
        SceneManager.LoadScene(nextRoom);
        GameObject.Find("Spawn").SetActive(true);
    }
}

public class PlayerInputGate : MonoBehaviour
{
}

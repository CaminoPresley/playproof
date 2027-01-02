using System.Threading.Tasks;
using UnityEngine;

public class Coin : MonoBehaviour
{
    [SerializeField] int worth = 1;
    [SerializeField] ParticleSystem sparkle;
    bool taken;

    void Update()
    {
        transform.Rotate(0, 90f * Time.deltaTime, 0);
        transform.position += Vector3.up * Mathf.Sin(Time.time) * 0.01f;
    }

    void OnTriggerEnter(Collider other)
    {
        if (taken || !other.CompareTag("Player"))
        {
            return;
        }
        taken = true;
        GameEvents.RaiseCoinTaken(worth);
        FadeOut();
    }

    async void FadeOut()
    {
        sparkle.Play();
        await Task.Delay(500);
        transform.localScale = Vector3.zero;
        Destroy(gameObject);
    }
}

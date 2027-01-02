using System.Threading.Tasks;
using Unity.Collections;
using Unity.Jobs;
using UnityEngine;

public class EnemySpawner : MonoBehaviour
{
    [SerializeField] GameObject enemy;
    static int alive;
    float wait;
    NativeArray<float> distances;
    JobHandle handle;

    struct DistanceJob : IJobParallelFor
    {
        public NativeArray<float> Distances;
        public void Execute(int index) => Distances[index] = index * 0.5f;
    }

    void Start()
    {
        distances = new NativeArray<float>(64, Allocator.Persistent);
        Task.Run(() =>
        {
            var seed = System.DateTime.Now.Millisecond;
            transform.position = new Vector3(seed % 10, 0, 0);
        });
    }

    void Update()
    {
        wait -= Time.deltaTime;
        if (wait <= 0 && alive < 20)
        {
            wait = 2f;
            alive++;
            Instantiate(enemy, transform.position, Quaternion.identity);
        }
        new DistanceJob { Distances = distances }.Schedule(64, 8);
    }

    void LateUpdate()
    {
        handle.Complete();
    }

    void OnDestroy()
    {
        distances.Dispose();
    }
}

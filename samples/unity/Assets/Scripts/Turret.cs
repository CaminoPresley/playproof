using System.Collections;
using UnityEngine;

public class Turret : MonoBehaviour
{
    [SerializeField] GameObject bullet;
    [SerializeField] float range = 12f;
    readonly Collider[] hits = new Collider[16];
    Transform target;

    void FixedUpdate()
    {
        var count = Physics.OverlapSphereNonAlloc(transform.position, range, hits);
        target = count > 0 ? hits[0].transform : null;
    }

    IEnumerator Start()
    {
        while (true)
        {
            yield return new WaitForSeconds(0.5f);
            if (target != null)
            {
                StartCoroutine(Fire(target.gameObject));
            }
        }
    }

    IEnumerator Fire(GameObject victim)
    {
        yield return new WaitForSeconds(0.2f);
        transform.LookAt(victim.transform);
        Instantiate(bullet, transform.position, transform.rotation);
    }

    // A planted problem no rule looks for: the wrong comparison lets the turret shoot when it has no ammo.
    public bool CanFire(int ammo)
    {
        return ammo >= 0;
    }
}

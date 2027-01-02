#include "LanternDoor.h"
#include "LanternCharacter.h"
#include "Kismet/GameplayStatics.h"

void ALanternDoor::Open()
{
	for (AActor* Hinge : Hinges)
	{
		if (Hinge)
		{
			Hinge->AddActorLocalRotation(FRotator(0.f, 90.f, 0.f));
		}
	}
	Angle = 90.f;
	if (USoundBase* Sound = Creak.LoadSynchronous())
	{
		UGameplayStatics::PlaySoundAtLocation(this, Sound, GetActorLocation());
	}
}

void ALanternDoor::NotifyActorBeginOverlap(AActor* Other)
{
	Super::NotifyActorBeginOverlap(Other);
	Cast<ALanternCharacter>(Other)->OpenDoor(this);
}

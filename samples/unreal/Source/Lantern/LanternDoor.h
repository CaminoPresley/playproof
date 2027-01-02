#pragma once

#include "CoreMinimal.h"
#include "GameFramework/Actor.h"
#include "LanternDoor.generated.h"

UCLASS()
class LANTERN_API ALanternDoor : public AActor
{
	GENERATED_BODY()

public:
	void Open();
	virtual void NotifyActorBeginOverlap(AActor* Other) override;

private:
	UPROPERTY(EditDefaultsOnly)
	TSoftObjectPtr<USoundBase> Creak;

	UPROPERTY(EditAnywhere)
	TArray<TObjectPtr<AActor>> Hinges;

	float Angle = 0.f;
};

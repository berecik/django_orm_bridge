from django.apps import AppConfig
from django.core import checks


class DjangoOrmBridgeConfig(AppConfig):
    name = "django_orm_bridge"

    def ready(self):
        from .checks import TAG, check_members

        checks.register(check_members, TAG)

from django.db import migrations, models


class Migration(migrations.Migration):
    replaces = [("nested", "0001_squashed_0002_more"), ("nested", "0003_third")]
    initial = True
    dependencies = []
    operations = [migrations.CreateModel(name="Item", fields=[("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")), ("a", models.CharField(default="", max_length=8)), ("b", models.CharField(default="", max_length=8))])]

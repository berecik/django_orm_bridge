from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [("nested", "0001_initial")]
    operations = [migrations.AddField(model_name="item", name="a", field=models.CharField(default="", max_length=8))]
